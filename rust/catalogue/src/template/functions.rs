use super::{Context, Result, collator, compare, compare_case, compare_with, number, regex, truth};
use rusqlite::{Connection, OptionalExtension};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

pub(super) fn is_zero_arg(name: &str) -> bool {
    matches!(
        name,
        "series_sort"
            | "has_cover"
            | "today"
            | "booksize"
            | "approximate_formats"
            | "formats_sizes"
            | "user_categories"
            | "virtual_libraries"
            | "annotation_count"
            | "current_library_name"
            | "current_library_path"
    )
}

pub(super) fn has_empty_argument(name: &str) -> bool {
    matches!(
        name,
        "first_non_empty"
            | "strcat"
            | "and"
            | "or"
            | "add"
            | "multiply"
            | "swap_around_articles"
            | "rating_to_stars"
            | "language_strings"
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
fn match_identifier_in_list(val: &str, id_name: &str) -> Result<Option<String>> {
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
            && k.trim() == want_key
        {
            let val_ok = match &want_re {
                Some(re) => re.is_match(v.trim())?,
                None => !v.trim().is_empty(),
            };
            if val_ok {
                return Ok(Some(format!("{}:{}", k.trim(), v.trim())));
            }
        }
    }
    Ok(None)
}
fn eval_group_template(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    template: &str,
    value: &str,
) -> Result<String> {
    let expanded = template.replace("[[", "{").replace("]]", "}");
    let template = expanded.as_str();
    if let Some(prog) = template.trim_start().strip_prefix("program:") {
        return ctx.program_with_db(prog, value, db);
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
        return sub.render_with_db(template, db);
    }
    Ok(template.to_owned())
}
const MAX_SUBSTITUTION_LEN: usize = 1024 * 1024;
const MAX_RANGE_LEN: i128 = 100_000;

fn push_bounded(out: &mut String, text: &str) -> Result<()> {
    if out.len().saturating_add(text.len()) > MAX_SUBSTITUTION_LEN {
        return Err("Template substitution is too long".into());
    }
    out.push_str(text);
    Ok(())
}

fn apply_re_group(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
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
                match templates.get(idx - 1) {
                    Some(tmpl) => {
                        if !tmpl.is_empty() {
                            push_bounded(&mut out, &eval_group_template(ctx, db, tmpl, gv)?)?;
                        }
                    }
                    None => {
                        push_bounded(&mut out, gv)?;
                    }
                }
            }
        }
        end = whole.end();
    }
    push_bounded(&mut out, &val[end..])?;
    Ok(out)
}
fn format_iso_language_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut paren_depth = 0usize;
    let mut at_word_start = true;
    let mut word = String::new();
    let flush_word = |word: &mut String, out: &mut String, first_word: bool, in_paren: bool| {
        if word.is_empty() {
            return;
        }
        let keep_lower = in_paren
            || (!first_word
                && matches!(
                    word.as_str(),
                    "and" | "of" | "or" | "to" | "in" | "the" | "de" | "la" | "el"
                ));
        if keep_lower {
            out.push_str(word);
        } else {
            let mut chars = word.chars();
            if let Some(c) = chars.next() {
                for up in c.to_uppercase() {
                    out.push(up);
                }
                out.push_str(chars.as_str());
            }
        }
        word.clear();
    };
    let mut first_word = true;
    for ch in raw.chars() {
        if ch == '(' {
            flush_word(&mut word, &mut out, first_word, paren_depth > 0);
            first_word = false;
            paren_depth += 1;
            out.push(ch);
            at_word_start = true;
        } else if ch == ')' {
            flush_word(&mut word, &mut out, first_word, paren_depth > 0);
            first_word = false;
            paren_depth = paren_depth.saturating_sub(1);
            out.push(ch);
            at_word_start = true;
        } else if ch.is_alphabetic() {
            word.push(ch);
            at_word_start = false;
        } else {
            if !at_word_start {
                flush_word(&mut word, &mut out, first_word, paren_depth > 0);
                first_word = false;
            }
            out.push(ch);
            at_word_start = true;
        }
    }
    flush_word(&mut word, &mut out, first_word, paren_depth > 0);
    out
}

fn language_display_name(code: &str) -> String {
    if let Some(canonical) = crate::languages::canonical(code)
        && let Some(raw_name) = crate::languages::raw_name(canonical)
    {
        return format_iso_language_name(raw_name);
    }
    code.to_owned()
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
fn substitute(value: &str, pattern: &str, repl: &str) -> Result<String> {
    use bindery_formats::replacement::{Part, compile};
    let re = regex(pattern)?;
    let parts = compile(repl, re.capture_names())?;
    let mut result = String::new();
    let mut end = 0;
    for capture in re.captures_iter(value) {
        let cap = capture?;
        let whole = cap.get(0).ok_or("Missing regex match")?;
        push_bounded(&mut result, &value[end..whole.start()])?;
        for part in &parts {
            let text = match part {
                Part::Text(text) => text.as_str(),
                Part::Capture(index) => cap.get(*index).map_or("", |m| m.as_str()),
            };
            push_bounded(&mut result, text)?;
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

fn union_items<'a>(
    first: impl Iterator<Item = &'a str>,
    second: impl Iterator<Item = &'a str>,
    sep: &str,
) -> String {
    // Calibre 9.21 `BuiltinListUnion`: `unique_first(list2) | unique_first(list1)`
    // using `dict.setdefault(icu_lower(item), item)` per list.
    let mut positions = HashMap::<String, usize>::new();
    let mut out = Vec::<&'a str>::new();
    for item in second {
        let key = item.to_lowercase();
        if let std::collections::hash_map::Entry::Vacant(e) = positions.entry(key) {
            e.insert(out.len());
            out.push(item);
        }
    }
    let mut seen_first = HashSet::<String>::new();
    for item in first {
        let key = item.to_lowercase();
        if !seen_first.insert(key.clone()) {
            continue;
        }
        if let Some(&pos) = positions.get(&key) {
            out[pos] = item;
        } else {
            positions.insert(key, out.len());
            out.push(item);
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
    let mut seen = HashSet::new();
    let mut total_work = 0usize;
    for item in list_items(src, sep)? {
        if re.is_match(item)? {
            let transformed = transform(item)?;
            total_work = total_work
                .saturating_add(joiner.len())
                .saturating_add(transformed.len());
            if total_work > MAX_SUBSTITUTION_LEN {
                return Err("Template substitution is too long".into());
            }
            for piece in transformed
                .split(sep)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if seen.insert(piece.to_lowercase()) {
                    out.push(piece.to_owned());
                }
            }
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

fn hierarchy_components<'a>(item: &'a str, sep: &str) -> Vec<&'a str> {
    if !item.contains(sep) {
        return vec![item];
    }
    let parts: Vec<&'a str> = item
        .split(sep)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() || parts.join(sep) != item {
        vec![item]
    } else {
        parts
    }
}

fn subitems(val: &str, start: &str, end: &str, sep: &str) -> Result<String> {
    if sep.is_empty() {
        return Err("subitems: the separator must not be empty".into());
    }
    if val.is_empty() {
        return Ok(String::new());
    }
    let start = start.trim().parse()?;
    let end = end.trim().parse()?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list_items(val, ",")? {
        let parts = if sep == "." {
            hierarchy_parts(item)
        } else {
            hierarchy_components(item, sep)
        };
        let joined = parts[slice_range(start, end, parts.len())]
            .join(sep)
            .trim()
            .to_owned();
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
        let re = regex(pattern)?;
        for item in &values {
            if re.is_match(item)? {
                return Ok((*result).to_owned());
            }
        }
    }
    Ok(default.to_owned())
}

fn str_in_list(val: &str, sep: &str, pairs: &[&str], default: &str) -> Result<String> {
    let values: Vec<String> = list_items(val, sep)?.map(str::to_lowercase).collect();
    for [candidates, result] in pairs.as_chunks::<2>().0 {
        let needles: Vec<String> = list_items(candidates, sep)?
            .map(str::to_lowercase)
            .collect();
        if needles.is_empty() {
            if values.is_empty() {
                return Ok((*result).to_owned());
            }
            continue;
        }
        if needles.iter().any(|n| values.contains(n)) {
            return Ok((*result).to_owned());
        }
    }
    Ok(default.to_owned())
}

fn search_library(
    ctx: &Context<'_>,
    db: Option<&Connection>,
    query: &str,
    values: Option<(&str, &str)>,
) -> Result<String> {
    let _guard = crate::search::TemplateSearchGuard::enter()
        .ok_or("Template search recursion limit exceeded")?;
    let stored = ctx.stored.ok_or("This template requires a library")?;
    let library = stored.library(
        if values.is_some() {
            "book_values"
        } else {
            "book_count"
        },
        db,
    )?;
    let search = library.search_checked(query)?;
    let books = library.books.iter().filter(|b| search.matches(b));
    let Some((column, sep)) = values else {
        return Ok(books.count().to_string());
    };
    let column = column.trim().to_lowercase();
    let known_builtin = matches!(
        column.as_str(),
        "title"
            | "id"
            | "authors"
            | "tags"
            | "series"
            | "series_index"
            | "rating"
            | "formats"
            | "pages"
            | "last_modified"
            | "timestamp"
            | "cover"
            | "size"
            | "sort"
            | "title_sort"
            | "series_sort"
            | "path"
            | "publisher"
            | "languages"
            | "identifiers"
            | "comments"
            | "pubdate"
            | "author_sort"
            | "uuid"
            | "news"
            | "au_map"
            | "ondevice"
            | "marked"
            | "in_tag_browser"
    );
    let known_custom = library
        .custom_columns
        .iter()
        .any(|c| c.key == column || (c.kind == "series" && format!("{}_index", c.key) == column));
    if !known_builtin && !known_custom {
        return Err(format!("Unknown column '{column}' in book_values()").into());
    }
    let is_custom_bool = library
        .custom_columns
        .iter()
        .any(|c| c.key == column && c.kind == "bool");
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
            "rating" => result.extend(
                b.extra
                    .get("rating")
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| ((v * 2.0).round() as i64).to_string()),
            ),
            "formats" => result.extend(b.formats.iter().map(|f| f.name.clone())),
            "pages" => result.extend(
                b.extra
                    .get("pages")
                    .into_iter()
                    .flatten()
                    .filter(|s| s.parse::<i64>().is_ok_and(|p| p > 0))
                    .cloned(),
            ),
            "last_modified" => {
                result.insert(b.modified.clone());
            }
            "timestamp" => result.extend(b.extra.get("date").into_iter().flatten().cloned()),
            "cover" => {
                let has = b.extra.get("cover").is_some_and(|v| !v.is_empty());
                result.insert(if has { "1" } else { "0" }.to_owned());
            }
            "size" => {
                if let Some(sizes) = b.extra.get("size").filter(|v| !v.is_empty()) {
                    result.extend(sizes.iter().cloned());
                } else {
                    result.insert("0".to_owned());
                }
            }
            "sort" => result.extend(b.extra.get("title_sort").into_iter().flatten().cloned()),
            "path" => {
                let path = b.directory.to_string_lossy().replace('\\', "/");
                if !path.is_empty() {
                    result.insert(path);
                }
            }
            field if is_custom_bool => result.extend(
                b.extra
                    .get(field)
                    .into_iter()
                    .flatten()
                    .map(|v| if v == "0" { "False" } else { "True" }.to_owned()),
            ),
            field => result.extend(b.extra.get(field).into_iter().flatten().cloned()),
        }
    }
    Ok(result.into_iter().collect::<Vec<_>>().join(sep))
}

fn find_current_book<'a>(
    library: &'a crate::library::Library,
    ctx: &Context<'_>,
) -> Option<&'a crate::library::Book> {
    let id = ctx.metadata.get("id")?.as_i64()?;
    library.books.iter().find(|b| b.id == id)
}

fn current_book_snapshot(
    ctx: &Context<'_>,
    db: Option<&Connection>,
    name: &str,
) -> Option<crate::library::Book> {
    let library = ctx.stored?.library(name, db).ok()?;
    find_current_book(&library, ctx).cloned()
}

fn split_composite_search_values(
    text: &str,
    col: &crate::library::CustomColumnSummary,
    is_names: bool,
) -> Vec<String> {
    if col.multiple {
        if is_names {
            crate::split_authors(text)
        } else {
            let sep = if col.separator.trim().is_empty() {
                ","
            } else {
                col.separator.trim()
            };
            text.split(sep)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect()
        }
    } else if text.is_empty() {
        Vec::new()
    } else {
        vec![text.to_owned()]
    }
}

fn overlay_book_metadata(
    base: &crate::library::Book,
    meta: &serde_json::Value,
    library: &crate::library::Library,
) -> crate::library::Book {
    let mut book = base.clone();
    let Some(obj) = meta.as_object() else {
        return book;
    };
    if let Some(title) = obj.get("title").and_then(serde_json::Value::as_str) {
        book.title = title.to_owned();
    }
    if let Some(authors) = obj.get("authors").and_then(serde_json::Value::as_array) {
        book.authors = authors
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    if let Some(tags) = obj.get("tags").and_then(serde_json::Value::as_array) {
        book.tags = tags
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    if let Some(series) = obj.get("series") {
        book.series = series
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    let set_single = |extra: &mut BTreeMap<String, Vec<String>>, key: &str, val: Option<String>| {
        if let Some(v) = val.filter(|s| !s.is_empty()) {
            extra.insert(key.to_owned(), vec![v]);
        } else {
            extra.remove(key);
        }
    };
    for (meta_key, extra_key) in [
        ("publisher", "publisher"),
        ("comments", "comments"),
        ("pubdate", "pubdate"),
        ("timestamp", "date"),
        ("title_sort", "title_sort"),
        ("author_sort", "author_sort"),
        ("series_sort", "series_sort"),
    ] {
        if let Some(v) = obj.get(meta_key) {
            set_single(&mut book.extra, extra_key, v.as_str().map(str::to_owned));
        }
    }
    if let Some(v) = obj.get("series_index") {
        let idx = v
            .as_f64()
            .filter(|n| n.is_finite())
            .map(float_text)
            .or_else(|| v.as_str().map(str::to_owned));
        set_single(&mut book.extra, "series_index", idx);
    }
    if let Some(langs) = obj.get("languages").and_then(serde_json::Value::as_array) {
        let vals: Vec<String> = langs
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if vals.is_empty() {
            book.extra.remove("languages");
        } else {
            book.extra.insert("languages".into(), vals);
        }
    }
    if let Some(v) = obj.get("rating") {
        let rating = v
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(|n| n.to_string());
        set_single(&mut book.extra, "rating", rating);
    }
    if let Some(idents) = obj
        .get("identifiers")
        .and_then(serde_json::Value::as_object)
    {
        let mut pairs = Vec::new();
        let mut isbns = Vec::new();
        for (scheme, val) in idents {
            if let Some(s) = val.as_str().filter(|s| !s.is_empty()) {
                let lower = scheme.to_ascii_lowercase();
                if lower == "isbn" {
                    isbns.push(s.to_owned());
                }
                pairs.push(format!("{lower}:{s}"));
            }
        }
        if pairs.is_empty() {
            book.extra.remove("identifiers");
        } else {
            book.extra.insert("identifiers".into(), pairs);
        }
        if isbns.is_empty() {
            book.extra.remove("isbn");
        } else {
            book.extra.insert("isbn".into(), isbns);
        }
    }
    for (key, val) in obj {
        if !key.starts_with('#') {
            continue;
        }
        if let Some(col) = library
            .custom_columns
            .iter()
            .find(|c| c.key == *key && c.kind == "composite")
        {
            match val {
                serde_json::Value::String(text) => {
                    let values = split_composite_search_values(
                        text,
                        col,
                        library.is_names_columns.contains(key),
                    );
                    if values.is_empty() {
                        book.extra.remove(key);
                    } else {
                        book.extra.insert(key.clone(), values);
                    }
                }
                serde_json::Value::Null => {
                    book.extra.remove(key);
                }
                _ => {}
            }
            continue;
        }
        let values: Vec<String> = match val {
            serde_json::Value::Null => Vec::new(),
            serde_json::Value::Bool(b) => vec![if *b { "1" } else { "0" }.into()],
            serde_json::Value::Number(n) => vec![n.to_string()],
            serde_json::Value::String(s) => {
                if s.is_empty() {
                    Vec::new()
                } else {
                    vec![s.clone()]
                }
            }
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            serde_json::Value::Object(_) => continue,
        };
        if values.is_empty() {
            book.extra.remove(key);
        } else {
            book.extra.insert(key.clone(), values);
        }
    }
    book
}

fn annotation_count(ctx: &Context<'_>, db: Option<&Connection>) -> i64 {
    if let Some(n) = ctx.metadata["annotation_count"].as_i64() {
        return n;
    }
    if let Some(items) = ctx.metadata["annotations"].as_array() {
        return items.len() as i64;
    }
    current_book_snapshot(ctx, db, "annotation_count")
        .map(|book| {
            book.extra
                .get("annotation_count")
                .and_then(|v| v.first())
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or_else(|| book.extra.get("annotations").map_or(0, |v| v.len() as i64))
        })
        .unwrap_or(0)
}

fn virtual_libraries(ctx: &Context<'_>, db: Option<&Connection>) -> String {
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
    let Some(library) = ctx
        .stored
        .and_then(|s| s.library_for_virtual_libraries(db).ok())
    else {
        return String::new();
    };
    let Some(base_book) = find_current_book(&library, ctx) else {
        return String::new();
    };
    let mut book = overlay_book_metadata(base_book, ctx.metadata, &library);
    let mut compiled_vls = Vec::new();
    let mut referenced_fields = BTreeSet::new();
    let mut has_template = false;
    for (name, query) in &library.virtual_libraries {
        if !query.trim().is_empty()
            && !query.to_ascii_lowercase().contains("virtual_libraries")
            && let Ok(search) = library.search_checked(query)
        {
            search.referenced_fields(&mut referenced_fields, &mut has_template);
            compiled_vls.push((name.as_str(), search));
        }
    }
    for col in library
        .custom_columns
        .iter()
        .filter(|c| c.kind == "composite")
    {
        let key_lower = col.key.to_lowercase();
        let referenced = has_template || referenced_fields.contains(&key_lower);
        if referenced
            && !crate::composite::is_active_composite(&key_lower)
            && let Ok(rendered) = (ctx.field)(&col.key)
        {
            let values = split_composite_search_values(
                &rendered,
                col,
                library.is_names_columns.contains(&col.key),
            );
            if values.is_empty() {
                book.extra.remove(&col.key);
            } else {
                book.extra.insert(col.key.clone(), values);
            }
        }
    }
    let mut names = Vec::new();
    for (name, search) in &compiled_vls {
        if search.matches(&book) {
            names.push(*name);
        }
    }
    names.join(", ")
}

fn human_readable(s: &str) -> String {
    let Ok(bytes) = s.trim().parse::<f64>() else {
        return String::new();
    };
    if !bytes.is_finite() {
        return String::new();
    }
    // Calibre rounds fractional bytes, then truncates scaled units at one decimal.
    let mut n = bytes.round_ties_even();
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB", "EB", "ZB", "YB"] {
        if n < 1024.0 {
            break;
        }
        n /= 1024.0;
        unit = next;
    }
    format!("{} {unit}", fmt_num((n * 10.0).trunc() / 10.0))
}

fn format_date_from_number_subfmt(fmt_trimmed: &str) -> Option<&str> {
    let lower = fmt_trimmed.to_ascii_lowercase();
    if lower == "from_number" {
        Some("iso")
    } else if lower.starts_with("from_number:") || lower.starts_with("from_number ") {
        let sub = fmt_trimmed["from_number".len() + 1..].trim();
        Some(if sub.is_empty() { "iso" } else { sub })
    } else {
        None
    }
}

// Calibre interprets unzoned input as local time, performs arithmetic on
// instants and displays the result in the local zone, including DST changes.
fn template_datetime(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let (dt, offset) = crate::composite::parse_calibre_datetime(raw)?;
    Some(match offset {
        Some(off) => dt.and_local_timezone(off).single()?.to_utc(),
        None => crate::metadata::local_naive_to_utc(dt),
    })
}

fn display_datetime(utc: chrono::DateTime<chrono::Utc>, fmt: &str) -> String {
    let local = utc.with_timezone(&chrono::Local);
    crate::composite::format_qt_datetime(local.naive_local(), Some(*local.offset()), fmt)
}

fn format_date(value: &str, fmt: &str) -> String {
    let trimmed = value.trim();
    let fmt_trimmed = fmt.trim();
    let fmt_lower = fmt_trimmed.to_ascii_lowercase();
    if let Some(sub_fmt) = format_date_from_number_subfmt(fmt_trimmed) {
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return String::new();
        }
        let Ok(secs) = trimmed.parse::<f64>() else {
            return "BAD DATE".to_owned();
        };
        if !secs.is_finite() {
            return "BAD DATE".to_owned();
        }
        let whole = secs.floor();
        if whole < (i64::MIN as f64) || whole >= (i64::MAX as f64) {
            return "BAD DATE".to_owned();
        }
        let nanos = ((secs - whole) * 1e9).round().clamp(0.0, 999_999_999.0) as u32;
        let Some(utc) = chrono::DateTime::<chrono::Utc>::from_timestamp(whole as i64, nanos) else {
            return "BAD DATE".to_owned();
        };
        return display_datetime(utc, sub_fmt);
    }
    if crate::is_undefined_datetime(trimmed) {
        return String::new();
    }
    let Some(utc) = template_datetime(trimmed) else {
        return "BAD DATE".to_owned();
    };
    if fmt_lower == "to_number" {
        return float_text(utc.timestamp() as f64 + f64::from(utc.timestamp_subsec_nanos()) / 1e9);
    }
    display_datetime(utc, fmt)
}

fn format_date_field(ctx: &Context<'_>, field_name: &str, fmt: &str) -> Result<String> {
    if !is_datetime_field(ctx, field_name) {
        return Err(format!("format_date_field: {field_name} is not a date field").into());
    }
    let raw = ctx.raw(field_name, Some(""));
    if crate::is_undefined_datetime(raw.trim()) {
        return Ok(String::new());
    }
    if let Some(sub_fmt) = format_date_from_number_subfmt(fmt.trim()) {
        return Ok(format_date(&raw, sub_fmt));
    }
    Ok(format_date(&raw, fmt))
}

fn is_datetime_field(ctx: &Context<'_>, field_name: &str) -> bool {
    let k = super::normalize_field_key(field_name);
    if matches!(k.as_str(), "pubdate" | "timestamp" | "last_modified") {
        return true;
    }
    if ctx.metadata["user_metadata"]
        .get(&k)
        .is_some_and(|d| d["datatype"] == "datetime")
    {
        return true;
    }
    ctx.value_normalized(&k)
        .get("__class__")
        .and_then(serde_json::Value::as_str)
        == Some("datetime.datetime")
}

fn date_arithmetic(date_str: &str, calc_spec: &str, fmt: Option<&str>) -> Result<String> {
    use chrono::TimeDelta;
    let trimmed = date_str.trim();
    if crate::is_undefined_datetime(trimmed) {
        return Ok(String::new());
    }
    let Some(mut dt) = template_datetime(trimmed) else {
        return Ok("BAD DATE".to_owned());
    };
    let mut rest = calc_spec;
    while !rest.is_empty() {
        let bytes = rest.as_bytes();
        let mut idx = usize::from(matches!(bytes[0], b'+' | b'-'));
        let digits_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == digits_start || idx >= bytes.len() {
            return Err(format!("date_arithmetic: invalid calculation specifier '{rest}'").into());
        }
        let unit = bytes[idx] as char;
        let amount: i64 = rest[..idx]
            .parse()
            .map_err(|_| format!("date_arithmetic: invalid calculation specifier '{rest}'"))?;
        let delta = match unit {
            's' => TimeDelta::try_seconds(amount),
            'm' => TimeDelta::try_minutes(amount),
            'h' => TimeDelta::try_hours(amount),
            'd' => TimeDelta::try_days(amount),
            'w' => TimeDelta::try_weeks(amount),
            'y' => amount.checked_mul(365).and_then(TimeDelta::try_days),
            _ => {
                return Err(
                    format!("date_arithmetic: invalid calculation specifier '{rest}'").into(),
                );
            }
        }
        .ok_or("Date arithmetic overflow")?;
        dt = dt
            .checked_add_signed(delta)
            .ok_or("Date arithmetic overflow")?;
        rest = &rest[idx + 1..];
    }
    Ok(display_datetime(
        dt,
        fmt.filter(|f| !f.is_empty()).unwrap_or("iso"),
    ))
}

fn format_duration(val: &str, template: &str, largest_unit: Option<&str>) -> Result<String> {
    let trimmed = val.trim();
    let secs = if trimmed.is_empty() {
        0.0
    } else {
        let Ok(parsed) = trimmed.parse::<f64>() else {
            return Ok(String::new());
        };
        if !parsed.is_finite() {
            return Ok(String::new());
        }
        parsed
    };
    let int_val = secs.abs().round_ties_even() as u64;
    let mut sign = if secs < 0.0 && int_val > 0 { "-" } else { "" };
    let mut rem = int_val;
    let rank = |c: char| match c.to_ascii_lowercase() {
        'w' => Some(4u8),
        'd' => Some(3u8),
        'h' => Some(2u8),
        'm' => Some(1u8),
        's' => Some(0u8),
        _ => None,
    };

    // Match Calibre's `r'\[(.)(:(.*?))?\]'` specifier tokens; arbitrary text outside is literal.
    enum Piece<'a> {
        Literal(&'a str),
        Selector {
            unit: char,
            show_zero: bool,
            segments: Option<Vec<&'a str>>,
        },
    }
    let mut pieces = Vec::new();
    let mut template_max_rank = None::<u8>;
    let mut pos = 0usize;
    while pos < template.len() {
        let rest = &template[pos..];
        let Some(open_rel) = rest.find('[') else {
            pieces.push(Piece::Literal(rest));
            break;
        };
        if open_rel > 0 {
            pieces.push(Piece::Literal(&rest[..open_rel]));
        }
        let after_open = &rest[open_rel + 1..];
        let Some(close_rel) = after_open.find(']') else {
            pieces.push(Piece::Literal(&rest[open_rel..]));
            break;
        };
        let inside = &after_open[..close_rel];
        let mut chars = inside.chars();
        if let Some(first) = chars.next()
            && first != '\n'
            && !inside.contains('\n')
            && matches!(chars.clone().next(), None | Some(':'))
        {
            let r = rank(first).ok_or_else(|| {
                format!("format_duration: The [{inside}] format specifier is not valid")
            })?;
            template_max_rank = Some(template_max_rank.map_or(r, |cur| cur.max(r)));
            let segments = chars
                .next()
                .map(|_| chars.as_str().split('|').collect::<Vec<_>>());
            if segments.as_ref().is_some_and(|s| s.len() > 3) {
                return Err(
                    format!("format_duration: The group {first} has too many suffixes").into(),
                );
            }
            pieces.push(Piece::Selector {
                unit: first.to_ascii_lowercase(),
                show_zero: first.is_ascii_uppercase(),
                segments,
            });
            pos += open_rel + 1 + close_rel + 1;
        } else {
            pieces.push(Piece::Literal(&rest[open_rel..open_rel + 1]));
            pos += open_rel + 1;
        }
    }

    let max_rank = if let Some(u) = largest_unit.map(str::trim).filter(|s| !s.is_empty()) {
        let mut chars = u.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => rank(c).ok_or_else(|| {
                format!("format_duration: invalid largest_unit '{u}' (expected w, d, h, m, or s)")
            })?,
            _ => {
                return Err(format!(
                    "format_duration: invalid largest_unit '{u}' (expected w, d, h, m, or s)"
                )
                .into());
            }
        }
    } else {
        template_max_rank.unwrap_or(0)
    };

    let weeks = (max_rank >= 4).then(|| {
        let v = rem / 604_800;
        rem %= 604_800;
        v
    });
    let days = (max_rank >= 3).then(|| {
        let v = rem / 86_400;
        rem %= 86_400;
        v
    });
    let hours = (max_rank >= 2).then(|| {
        let v = rem / 3_600;
        rem %= 3_600;
        v
    });
    let minutes = (max_rank >= 1).then(|| {
        let v = rem / 60;
        rem %= 60;
        v
    });
    let seconds = Some(rem);

    let mut result = String::new();
    for piece in pieces {
        match piece {
            Piece::Literal(lit) => result.push_str(lit),
            Piece::Selector {
                unit,
                show_zero,
                segments,
            } => {
                let (val_opt, test_val) = match unit {
                    'w' => (weeks, 604_800u64),
                    'd' => (days, 86_400u64),
                    'h' => (hours, 3_600u64),
                    'm' => (minutes, 60u64),
                    _ => (seconds, 0u64),
                };
                let Some(v) = val_opt else {
                    continue;
                };
                if v == 0 && !show_zero && unit != 's' && int_val < test_val {
                    continue;
                }
                result.push_str(sign);
                sign = "";
                result.push_str(&v.to_string());
                match segments.as_deref() {
                    None => {
                        result.push(unit);
                        result.push(' ');
                    }
                    Some([only]) => result.push_str(only),
                    Some([other, one]) => result.push_str(if v == 1 { one } else { other }),
                    Some([zero, one, many]) => result.push_str(match v {
                        0 => zero,
                        1 => one,
                        _ => many,
                    }),
                    Some(_) => {}
                }
            }
        }
    }
    Ok(result)
}

fn encode_for_url(val: &str, use_plus: bool) -> String {
    let mut out = String::with_capacity(val.len());
    for byte in val.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' if use_plus => out.push('+'),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn build_query_string(pairs: &[&str]) -> String {
    let mut parts = Vec::with_capacity(pairs.len() / 2);
    for [k, v] in pairs.as_chunks::<2>().0 {
        parts.push(format!("{k}={}", encode_for_url(v.trim(), true)));
    }
    parts.join("&")
}

fn query_string_triads(args: &[&str]) -> Result<String> {
    if args.is_empty() || !args.len().is_multiple_of(3) {
        return Err("query_string requires at least one group of 3 arguments".into());
    }
    let mut parts = Vec::with_capacity(args.len() / 3);
    for [name, value, how] in args.as_chunks::<3>().0 {
        let trimmed = value.trim();
        let encoded = match *how {
            "0" => encode_for_url(trimmed, true),
            "1" => encode_for_url(trimmed, false),
            "2" => trimmed.to_owned(),
            other => {
                return Err(format!(
                    "query_string: how_to_encode must be '0', '1', or '2', got '{other}'"
                )
                .into());
            }
        };
        parts.push(format!("{name}={encoded}"));
    }
    Ok(parts.join("&"))
}

fn book_data_dir(ctx: &Context<'_>, db: Option<&Connection>) -> Option<std::path::PathBuf> {
    let root = ctx.stored.and_then(|s| s.root())?;
    let book_dir = if let Some(rel) = ctx.metadata.get("path").and_then(|v| v.as_str())
        && !rel.is_empty()
    {
        crate::journal::path_inside(root, Path::new(rel)).ok()
    } else {
        current_book_snapshot(ctx, db, "extra_files")
            .and_then(|b| crate::journal::path_inside(root, &b.directory).ok())
    }?;
    let data_dir = book_dir.join("data");
    data_dir.is_dir().then_some(data_dir)
}

fn resolve_extra_file(
    ctx: &Context<'_>,
    db: Option<&Connection>,
    file_name: &str,
) -> Option<std::path::PathBuf> {
    let data_dir = book_data_dir(ctx, db)?;
    let normalized = file_name.trim().replace('\\', "/");
    if normalized.is_empty() || normalized.contains(':') {
        return None;
    }
    let path = crate::journal::path_inside(&data_dir, Path::new(&normalized)).ok()?;
    path.is_file().then_some(path)
}

fn extra_file_size(ctx: &Context<'_>, db: Option<&Connection>, file_name: &str) -> String {
    let Some(path) = resolve_extra_file(ctx, db, file_name) else {
        return "-1".to_owned();
    };
    std::fs::metadata(path)
        .ok()
        .map_or_else(|| "-1".to_owned(), |m| m.len().to_string())
}

fn extra_file_modtime(
    ctx: &Context<'_>,
    db: Option<&Connection>,
    file_name: &str,
    format_string: &str,
) -> String {
    let Some(path) = resolve_extra_file(ctx, db, file_name) else {
        return "-1".to_owned();
    };
    let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) else {
        return "-1".to_owned();
    };
    let secs = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    };
    if format_string.is_empty() {
        return float_text(secs);
    }
    let whole = secs.floor();
    let nanos = ((secs - whole) * 1e9).round().clamp(0.0, 999_999_999.0) as u32;
    let Some(utc) = chrono::DateTime::<chrono::Utc>::from_timestamp(whole as i64, nanos) else {
        return "-1".to_owned();
    };
    let local = utc.with_timezone(&chrono::Local);
    crate::composite::format_qt_datetime(local.naive_local(), Some(*local.offset()), format_string)
}

pub(super) fn eval_range_values(args: &[&str]) -> Result<Vec<i64>> {
    let to_int = |s: &str| -> Result<i64> {
        let v = number(s)?;
        if !v.is_finite() {
            return Err("range argument must be finite".into());
        }
        Ok(v.trunc() as i64)
    };
    let (mut i, end, step, limit) = match args {
        [stop] => (0, to_int(stop)?, 1, 1000),
        [start, stop] => (to_int(start)?, to_int(stop)?, 1, 1000),
        [start, stop, step] => (to_int(start)?, to_int(stop)?, to_int(step)?, 1000),
        [start, stop, step, limit] => {
            (to_int(start)?, to_int(stop)?, to_int(step)?, to_int(limit)?)
        }
        _ => return Err("range expects 1 to 4 numbers".into()),
    };
    if step == 0 {
        return Err("range() arg 3 must not be zero".into());
    }
    let distance = if step > 0 {
        i128::from(end) - i128::from(i)
    } else {
        i128::from(i) - i128::from(end)
    };
    let size = if distance <= 0 {
        0
    } else {
        (distance - 1) / i128::from(step.unsigned_abs()) + 1
    };
    if size > i128::from(limit) {
        return Err(format!("range: length ({size}) longer than limit ({limit})").into());
    }
    if size > MAX_RANGE_LEN {
        return Err(
            format!("range: length ({size}) exceeds maximum allowed ({MAX_RANGE_LEN})").into(),
        );
    }
    let mut values = Vec::with_capacity(size as usize);
    for _ in 0..size {
        values.push(i);
        i = i.saturating_add(step);
    }
    Ok(values)
}

fn make_url_extended(scheme: &str, authority: &str, path: &str, rest: &[&str]) -> Result<String> {
    let qs = if rest.len() == 1 {
        rest[0].to_owned()
    } else if rest.len() >= 2 && rest.len().is_multiple_of(2) {
        let mut parts = Vec::with_capacity(rest.len() / 2);
        for [k, v] in rest.as_chunks::<2>().0 {
            parts.push(format!("{k}={}", encode_for_url(v.trim(), true)));
        }
        parts.join("&")
    } else if rest.is_empty() {
        return Err("make_url_extended requires at least 5 arguments".into());
    } else {
        return Err("make_url_extended requires an odd number of arguments".into());
    };
    let is_file = scheme.eq_ignore_ascii_case("file");
    let sep = if !authority.is_empty() || is_file {
        "/"
    } else {
        ""
    };
    let norm_path = path.trim_start_matches('/');
    let base = format!("{scheme}://{authority}{sep}{norm_path}");
    if qs.is_empty() {
        Ok(base)
    } else {
        Ok(format!("{base}?{qs}"))
    }
}

fn width_from_pages(val: &str, rest: &[&str]) -> Result<String> {
    let mut max_pages: i64 = 1500;
    let mut log_factor: f64 = 2.0;
    let mut default_width = "0.3";
    match rest {
        [] => {}
        [m] => {
            if !m.trim().is_empty() {
                max_pages = m.trim().parse()?;
            }
        }
        [m, lf] => {
            if !m.trim().is_empty() {
                max_pages = m.trim().parse()?;
            }
            if !lf.trim().is_empty() {
                log_factor = lf.trim().parse()?;
            }
        }
        [m, lf, def] => {
            if !m.trim().is_empty() {
                max_pages = m.trim().parse()?;
            }
            if !lf.trim().is_empty() {
                log_factor = lf.trim().parse()?;
            }
            default_width = def;
        }
        _ => return Err("width_from_pages expects 1 to 4 arguments".into()),
    }
    let trimmed = val.trim();
    let parsed_pages = trimmed.parse::<i64>().ok().or_else(|| {
        trimmed
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && f.fract() == 0.0)
            .map(|f| f as i64)
    });
    let Some(pages) = parsed_pages.filter(|&p| p >= 0) else {
        return Ok(default_width.to_owned());
    };
    if max_pages <= 0 || !log_factor.is_finite() || log_factor <= 0.0 {
        return Ok(default_width.to_owned());
    }
    let f = (pages as f64 / max_pages as f64).clamp(0.0, 1.0);
    let w = (1.0 + f * log_factor).ln() / (1.0 + log_factor).ln();
    Ok(float_text(w))
}

fn book_data_files(
    ctx: &Context<'_>,
    db: Option<&Connection>,
    pattern: Option<&str>,
) -> Result<Vec<String>> {
    let Some(data_dir) = book_data_dir(ctx, db) else {
        return Ok(Vec::new());
    };
    let filter_re = match pattern.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => Some(regex(p)?),
        None => None,
    };
    let mut names = Vec::new();
    let mut stack = vec![(data_dir, String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name();
            if crate::config::file_manager_metadata(&fname) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let part = fname.to_string_lossy();
            let rel = if prefix.is_empty() {
                part.into_owned()
            } else {
                format!("{prefix}/{part}")
            };
            if ft.is_dir() {
                stack.push((entry.path(), rel));
            } else if ft.is_file() {
                if let Some(ref re) = filter_re
                    && !re.is_match(&rel)?
                {
                    continue;
                }
                names.push(rel);
            }
        }
    }
    names.sort();
    Ok(names)
}

fn with_db<T>(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    f: impl FnOnce(&rusqlite::Connection) -> T,
) -> Option<T> {
    if let Some(conn) = db {
        return Some(f(conn));
    }
    let root = ctx.stored.and_then(|s| s.root())?;
    let conn = crate::connect_read(root).ok()?;
    Some(f(&conn))
}

fn db_root<'a>(
    ctx: &'a Context<'_>,
    db: Option<&'a rusqlite::Connection>,
) -> Option<std::path::PathBuf> {
    if let Some(root) = ctx.stored.and_then(|s| s.root()) {
        return Some(root.to_owned());
    }
    db.and_then(|c| c.path())
        .and_then(|p| Path::new(p).parent())
        .map(Path::to_owned)
}

fn book_format_files(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
) -> Vec<(String, std::path::PathBuf)> {
    let Some(id) = ctx.metadata.get("id").and_then(|v| v.as_i64()) else {
        return Vec::new();
    };
    let Some(root) = db_root(ctx, db) else {
        return Vec::new();
    };
    with_db(ctx, db, |conn| {
        let book_row: Option<(String, String)> = conn
            .query_row("SELECT title, path FROM books WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .ok()
            .flatten();
        let Some((title, rel_path)) = book_row else {
            return Vec::new();
        };
        let Ok(book_dir) = crate::journal::path_inside(&root, Path::new(&rel_path)) else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare("SELECT format, name FROM data WHERE book=?1 ORDER BY id")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (fmt, stem) in rows.flatten() {
            let format = crate::library::Format {
                name: fmt.clone(),
                stem,
            };
            if let Ok(Some(path)) = crate::library::existing_format(&book_dir, &title, &format) {
                out.push((fmt.to_ascii_uppercase(), path));
            }
        }
        out
    })
    .unwrap_or_default()
}

fn formats_sizes(ctx: &Context<'_>, db: Option<&rusqlite::Connection>) -> String {
    let Some(id) = ctx.metadata.get("id").and_then(|v| v.as_i64()) else {
        return String::new();
    };
    with_db(ctx, db, |conn| {
        let Ok(mut stmt) = conn
            .prepare("SELECT UPPER(format), uncompressed_size FROM data WHERE book=?1 ORDER BY id")
        else {
            return String::new();
        };
        let Ok(rows) = stmt.query_map([id], |r| {
            Ok(format!(
                "{}:{}",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?
            ))
        }) else {
            return String::new();
        };
        rows.flatten().collect::<Vec<_>>().join(",")
    })
    .unwrap_or_default()
}

fn approximate_formats(ctx: &Context<'_>, db: Option<&rusqlite::Connection>) -> String {
    if let Some(id) = ctx.metadata.get("id").and_then(|v| v.as_i64())
        && let Some(mut fmts) = with_db(ctx, db, |conn| {
            let Ok(mut stmt) = conn.prepare("SELECT UPPER(format) FROM data WHERE book=?1") else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([id], |r| r.get::<_, String>(0)) else {
                return Vec::new();
            };
            rows.flatten().collect::<Vec<_>>()
        })
    {
        fmts.sort();
        return fmts.join(",");
    }
    if let Some(arr) = ctx.metadata.get("formats").and_then(|v| v.as_array()) {
        let mut fmts: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_ascii_uppercase())
            .collect();
        fmts.sort();
        return fmts.join(",");
    }
    String::new()
}

fn formats_modtimes(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    date_fmt: &str,
) -> String {
    let files = book_format_files(ctx, db);
    let mut entries: Vec<(String, std::time::SystemTime)> = files
        .into_iter()
        .filter_map(|(fmt, path)| {
            let mtime = std::fs::metadata(path).ok()?.modified().ok()?;
            Some((fmt, mtime))
        })
        .collect();
    entries.sort_by_key(|b| std::cmp::Reverse(b.1));
    entries
        .into_iter()
        .filter_map(|(fmt, mtime)| {
            let secs = match mtime.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
                Err(e) => {
                    let d = e.duration();
                    if d.subsec_nanos() == 0 {
                        (-(d.as_secs() as i64), 0)
                    } else {
                        (-(d.as_secs() as i64) - 1, 1_000_000_000 - d.subsec_nanos())
                    }
                }
            };
            let utc = chrono::DateTime::<chrono::Utc>::from_timestamp(secs.0, secs.1)?;
            let local = utc.with_timezone(&chrono::Local);
            let formatted = crate::composite::format_qt_datetime(
                local.naive_local(),
                Some(*local.offset()),
                date_fmt,
            );
            Some(format!("{fmt}:{formatted}"))
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn formats_paths(ctx: &Context<'_>, db: Option<&rusqlite::Connection>, sep: &str) -> String {
    book_format_files(ctx, db)
        .into_iter()
        .map(|(fmt, path)| format!("{fmt}:{}", path.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(sep)
}

fn formats_path_segments(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    with_author: &str,
    with_title: &str,
    with_format: &str,
    with_ext: &str,
    sep: &str,
) -> String {
    let files = book_format_files(ctx, db);
    let Some((_, path)) = files.into_iter().next() else {
        return "No book formats found so the path can't be generated".to_owned();
    };
    let file_name = if with_ext.is_empty() || with_ext == "0" {
        path.file_stem()
    } else {
        path.file_name()
    }
    .map(|s| s.to_string_lossy().into_owned())
    .unwrap_or_default();
    let title_dir = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let author_dir = path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut parts = Vec::new();
    if with_author == "1" {
        parts.push(author_dir);
    }
    if with_title == "1" {
        parts.push(title_dir);
    }
    if with_format == "1" {
        parts.push(file_name);
    }
    parts.join(sep)
}

fn reading_progress(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    book_id_str: &str,
    rest: &[&str],
) -> Result<String> {
    if rest.len() > 4 {
        return Err("Incorrect number of arguments for function reading_progress".into());
    }
    let book_id: i64 = book_id_str
        .trim()
        .parse()
        .map_err(|_| format!("reading_progress: invalid book_id '{}'", book_id_str.trim()))?;
    let for_user = rest.first().copied().unwrap_or("");
    let output_fmt = rest.get(1).copied().unwrap_or("page_count");
    let which = rest.get(2).copied().unwrap_or("most_recent");
    let fmt = rest.get(3).copied().unwrap_or("");
    let order_by = if matches!(which, "furthest" | "farthest") {
        "pos_frac"
    } else {
        "epoch"
    };
    let (record_pos_frac, page_count): (Option<f64>, i64) = with_db(ctx, db, |conn| {
        let pos_frac = if conn
            .table_exists(None, "last_read_positions")
            .unwrap_or(false)
        {
            let mut sql = String::from("SELECT pos_frac FROM last_read_positions WHERE book=?1");
            let mut params: Vec<rusqlite::types::Value> = vec![book_id.into()];
            if !fmt.is_empty() {
                sql.push_str(" AND format=?2");
                params.push(fmt.to_ascii_uppercase().into());
                if !for_user.is_empty() {
                    sql.push_str(" AND user=?3");
                    params.push(for_user.to_owned().into());
                }
            } else if !for_user.is_empty() {
                sql.push_str(" AND user=?2");
                params.push(for_user.to_owned().into());
            }
            sql.push_str(" ORDER BY ");
            sql.push_str(order_by);
            sql.push_str(" DESC LIMIT 1");
            conn.query_row(&sql, rusqlite::params_from_iter(params), |r| {
                r.get::<_, f64>(0)
            })
            .optional()
            .ok()
            .flatten()
            .filter(|f| f.is_finite())
        } else {
            None
        };
        let pages = if output_fmt == "page_count"
            && conn.table_exists(None, "books_pages_link").unwrap_or(false)
        {
            conn.query_row(
                "SELECT pages FROM books_pages_link WHERE book=?1",
                [book_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(0)
        } else {
            0
        };
        (pos_frac, pages)
    })
    .unwrap_or((None, 0));

    let pos_frac = record_pos_frac.unwrap_or(0.0);
    let pct_int = (pos_frac * 100.0).round_ties_even() as i64;
    Ok(match output_fmt {
        "percent" => format!("{pct_int}%"),
        "percent_number" => pct_int.to_string(),
        "page_count" => {
            if page_count > 0 {
                let pages_read = (pos_frac * page_count as f64).trunc() as i64;
                format!("{pages_read} / {page_count}")
            } else {
                format!("{pct_int}%")
            }
        }
        _ => match record_pos_frac {
            Some(f) => float_text(f),
            None => "0".to_owned(),
        },
    })
}

fn field_ui_separator(ctx: &Context<'_>, field: &str) -> &'static str {
    let col = crate::links::CategoryTable::normalize_colname(field);
    if col == "authors"
        || ctx.metadata["user_metadata"]
            .get(&col)
            .is_some_and(|d| d["display"]["is_names"] == true)
    {
        " & "
    } else {
        ", "
    }
}

fn wrap_note_html(doc: &str) -> String {
    let lower = doc.to_ascii_lowercase();
    if let Some(body_open) = lower.find("<body")
        && let Some(rel_gt) = doc[body_open..].find('>')
    {
        let content_start = body_open + rel_gt + 1;
        if let Some(rel_close) = lower[content_start..].rfind("</body>") {
            let inner = &doc[content_start..content_start + rel_close];
            return format!("<div>{inner}</div>");
        }
    }
    format!("<div>{doc}</div>")
}

fn extract_note_plain_text(doc: &str, searchable: &str) -> String {
    if let Some((_, rest)) = searchable.split_once('\n') {
        return rest.to_owned();
    }
    if !searchable.trim().is_empty() {
        return searchable.to_owned();
    }
    crate::notes::html_to_plain_text(doc)
}

fn author_sorts(ctx: &Context<'_>, db: Option<&rusqlite::Connection>, val_sep: &str) -> String {
    let rules = crate::author_order::AuthorOrder::load();
    if let Some(id) = ctx.metadata.get("id").and_then(|v| v.as_i64())
        && let Some(pairs) = with_db(ctx, db, |conn| {
            let Ok(mut stmt) = conn.prepare(
                "SELECT replace(a.name, '|', ','), coalesce(a.sort, '')
                 FROM books_authors_link l
                 JOIN authors a ON a.id = l.author
                 WHERE l.book = ?1
                 ORDER BY l.id",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) else {
                return Vec::new();
            };
            rows.flatten().collect::<Vec<_>>()
        })
    {
        return pairs
            .into_iter()
            .filter(|(n, _)| !n.trim().is_empty())
            .map(|(n, s)| if s.is_empty() { rules.sort(&n) } else { s })
            .collect::<Vec<_>>()
            .join(val_sep);
    }
    let sort_map = ctx
        .metadata
        .get("author_sort_map")
        .and_then(|v| v.as_object());
    let Some(authors) = ctx.metadata.get("authors").and_then(|v| v.as_array()) else {
        return String::new();
    };
    authors
        .iter()
        .filter_map(|v| v.as_str())
        .filter(|n| !n.trim().is_empty())
        .map(|n| {
            sort_map
                .and_then(|m| m.get(n))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map_or_else(|| rules.sort(n), str::to_owned)
        })
        .collect::<Vec<_>>()
        .join(val_sep)
}

fn author_links(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    val_sep: &str,
    pair_sep: &str,
) -> String {
    let Some(book_id) = ctx.metadata.get("id").and_then(|v| v.as_i64()) else {
        return String::new();
    };
    let mut pairs: Vec<(String, String)> = with_db(ctx, db, |conn| {
        crate::links::author_links_for_book(conn, book_id).unwrap_or_default()
    })
    .unwrap_or_default()
    .into_iter()
    .filter(|(_, link)| !link.is_empty())
    .collect();
    if pairs.is_empty() {
        return String::new();
    }
    let col = collator();
    pairs.sort_by(|a, b| compare_with(col.as_deref(), &a.0, &b.0));
    pairs
        .into_iter()
        .map(|(name, link)| format!("{name}{val_sep}{link}"))
        .collect::<Vec<_>>()
        .join(pair_sep)
}

fn check_yes_no(
    ctx: &Context<'_>,
    field_name: &str,
    is_undefined: &str,
    is_false: &str,
    is_true: &str,
) -> Result<String> {
    match ctx.value(field_name) {
        serde_json::Value::Null => Ok(if is_undefined == "1" { "Yes" } else { "" }.into()),
        serde_json::Value::Bool(false) => Ok(if is_false == "1" { "Yes" } else { "" }.into()),
        serde_json::Value::Bool(true) => Ok(if is_true == "1" { "Yes" } else { "" }.into()),
        _ => Err("check_yes_no requires the field be a Yes/No custom column".into()),
    }
}

fn first_matching_cmp(args: &[&str]) -> Result<String> {
    if args.len() < 2 || !args.len().is_multiple_of(2) {
        return Err("first_matching_cmp requires an even number of arguments".into());
    }
    let val = number(args[0])?;
    let (else_result, pairs) = args[1..].split_last().unwrap();
    for [cmp_str, result] in pairs.as_chunks::<2>().0 {
        let c = number(cmp_str)?;
        if val < c {
            return Ok((*result).to_owned());
        }
    }
    Ok((*else_result).to_owned())
}

fn is_multiple_custom(ctx: &Context<'_>, key: &str) -> bool {
    let Some(um) = ctx.metadata["user_metadata"].get(key) else {
        return false;
    };
    if um.get("datatype").and_then(serde_json::Value::as_str) == Some("composite") {
        return false;
    }
    um.get("is_multiple")
        .is_some_and(crate::custom::is_multiple_value)
        || um
            .get("is_multiple2")
            .is_some_and(crate::custom::is_multiple_value)
}

pub(super) fn field_list_items(ctx: &Context<'_>, field_name: &str) -> Result<Vec<String>> {
    let normalized = super::normalize_field_key(field_name);
    let key = match normalized.as_str() {
        "author" => "authors",
        "tag" => "tags",
        "format" => "formats",
        "language" => "languages",
        other => other,
    };
    if ctx.metadata["user_metadata"]
        .get(key)
        .and_then(|um| um.get("datatype"))
        .and_then(serde_json::Value::as_str)
        == Some("composite")
    {
        return Err(format!("Field '{field_name}' is either not a field or not a list").into());
    }
    let known_list = matches!(
        key,
        "authors" | "tags" | "formats" | "languages" | "identifiers"
    ) || is_multiple_custom(ctx, key);
    match ctx.value_normalized(key) {
        serde_json::Value::Array(arr) => Ok(arr
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()),
        serde_json::Value::Object(map) if key == "identifiers" => Ok(map
            .iter()
            .filter_map(|(k, v)| {
                let v = v.as_str()?.trim();
                if v.is_empty() {
                    None
                } else {
                    Some(format!("{k}:{v}"))
                }
            })
            .collect()),
        serde_json::Value::Null if known_list => Ok(Vec::new()),
        serde_json::Value::String(s) if known_list => {
            let sep = if key == "authors"
                || ctx.metadata["user_metadata"]
                    .get(key)
                    .is_some_and(|d| d["display"]["is_names"] == true)
            {
                "&"
            } else {
                ","
            };
            Ok(s.split(sep)
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect())
        }
        _ => Err(format!("Field '{field_name}' is either not a field or not a list").into()),
    }
}

fn list_count_field(ctx: &Context<'_>, field_name: &str) -> Result<String> {
    Ok(field_list_items(ctx, field_name)?.len().to_string())
}

fn percent_encode_id(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn amazon_suffix(region: &str) -> Option<&'static str> {
    match region {
        "uk" => Some("co.uk"),
        "au" => Some("com.au"),
        "jp" => Some("co.jp"),
        "br" => Some("com.br"),
        "com" => Some("com"),
        "de" => Some("de"),
        "fr" => Some("fr"),
        "es" => Some("es"),
        "it" => Some("it"),
        "ca" => Some("ca"),
        "in" => Some("in"),
        "nl" => Some("nl"),
        "cn" => Some("cn"),
        "se" => Some("se"),
        _ => None,
    }
}

fn is_valid_asin(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn load_amazon_prefs() -> serde_json::Value {
    let from_json = crate::preferences::read_json("metadata_sources/Amazon.com.json");
    if !from_json.is_null() {
        return from_json;
    }
    crate::preferences::read_json("metadata_sources/Amazon.com.py.json")
}

fn amazon_book_url(
    ordered_keys: &[String],
    id_map: &HashMap<String, String>,
    amazon_prefs: &serde_json::Value,
) -> Option<(String, String, String, String, String)> {
    let mut found: Option<(&str, &str, &str)> = None;
    for key in ordered_keys {
        let val = id_map[key].as_str();
        if matches!(key.as_str(), "amazon" | "asin") {
            found = Some((key.as_str(), "com", val));
            break;
        }
        if let Some(region) = key.strip_prefix("amazon_")
            && amazon_suffix(region).is_some()
        {
            found = Some((key.as_str(), region, val));
            break;
        }
    }
    if found.is_none()
        && amazon_prefs["use_mobi_asin"].as_bool().unwrap_or(false)
        && let Some(val) = id_map.get("mobi-asin")
        && is_valid_asin(val)
    {
        let region = amazon_prefs["domain"]
            .as_str()
            .filter(|r| amazon_suffix(r).is_some())
            .unwrap_or("com");
        found = Some(("mobi-asin", region, val.as_str()));
    }
    let (matched_key, region, val) = found?;
    let suffix = amazon_suffix(region)?;
    let encoded = percent_encode_id(val);
    let (name, id_type) = if region == "com" {
        ("Amazon.com".to_owned(), "amazon".to_owned())
    } else {
        (format!("Amazon.{region}"), format!("amazon_{region}"))
    };
    Some((
        matched_key.to_owned(),
        name,
        id_type,
        val.to_owned(),
        format!("https://www.amazon.{suffix}/dp/{encoded}"),
    ))
}

fn check_issn(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            'x' | 'X' => Some('X'),
            _ => None,
        })
        .collect();
    let bytes = cleaned.as_bytes();
    if bytes.len() != 8 || bytes.iter().all(|&b| b == b'0') {
        return None;
    }
    let mut sum: u32 = 0;
    for (i, &b) in bytes[..7].iter().enumerate() {
        if !b.is_ascii_digit() {
            return None;
        }
        sum += (8 - i as u32) * u32::from(b - b'0');
    }
    let check = (11 - (sum % 11)) % 11;
    let expected = if check == 10 {
        b'X'
    } else {
        b'0' + check as u8
    };
    (bytes[7] == expected).then_some(cleaned)
}

fn is_uri_or_url_key(key: &str) -> bool {
    key.strip_prefix("uri")
        .or_else(|| key.strip_prefix("url"))
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
}

fn decode_identifier_url(val: &str) -> Option<String> {
    // Calibre replaces `|` -> `:` in the scheme prefix (first 8 chars) and `|` -> `,` after.
    let split_at = val.char_indices().nth(8).map_or(val.len(), |(idx, _)| idx);
    let candidate = format!(
        "{}{}",
        val[..split_at].replace('|', ":"),
        val[split_at..].replace('|', ",")
    );
    let (scheme, rest) = candidate.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    if rest.is_empty() {
        return None;
    }
    Some(candidate)
}

fn url_display_name(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if !authority.is_empty() {
        return Some(authority.to_owned());
    }
    let path_part = &rest[auth_end..];
    let path_end = path_part.find(['?', '#']).unwrap_or(path_part.len());
    let path = &path_part[..path_end];
    (!path.is_empty()).then(|| path.to_owned())
}

fn escape_xml(s: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

fn load_id_link_rules() -> serde_json::Value {
    let from_json = crate::preferences::read_json("metadata_sources/global.json");
    if let Some(rules) = from_json.get("id_link_rules")
        && !rules.is_null()
    {
        return rules.clone();
    }
    let from_py_json = crate::preferences::read_json("metadata_sources/global.py.json");
    if let Some(rules) = from_py_json.get("id_link_rules")
        && !rules.is_null()
    {
        return rules.clone();
    }
    crate::preferences::read_tweaks()
        .get("id_link_rules")
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn urls_from_identifiers(identifiers: &str, sort_results: &str) -> String {
    let mut ordered_keys: Vec<String> = Vec::new();
    let mut id_map: HashMap<String, String> = HashMap::new();
    for piece in identifiers.split(',') {
        if let Some((raw_k, raw_v)) = piece.split_once(':') {
            let k = raw_k.trim().to_ascii_lowercase();
            let v = raw_v.trim();
            if !k.is_empty() && !v.is_empty() {
                if !id_map.contains_key(&k) {
                    ordered_keys.push(k.clone());
                }
                id_map.insert(k, v.to_owned());
            }
        }
    }
    if ordered_keys.is_empty() {
        return String::new();
    }
    let rules = load_id_link_rules();
    let amazon_prefs = load_amazon_prefs();
    let mut amazon_match = amazon_book_url(&ordered_keys, &id_map, &amazon_prefs);
    let mut results: Vec<(String, String, String, String)> = Vec::new();
    let push_if_valid = |out: &mut Vec<(String, String, String, String)>,
                         name: Option<String>,
                         id_type: &str,
                         id_val: String,
                         url: String|
     -> bool {
        let Some(default_name) = url_display_name(&url) else {
            return false;
        };
        let label = name.unwrap_or(default_name);
        out.push((label, id_type.to_owned(), id_val, url));
        true
    };
    let apply_rules = |out: &mut Vec<(String, String, String, String)>,
                       rule_list: Option<&serde_json::Value>,
                       key: &str,
                       decoded: &str,
                       encoded: &str|
     -> bool {
        let Some(entries) = rule_list.and_then(serde_json::Value::as_array) else {
            return false;
        };
        let mut added = false;
        for entry in entries {
            let Some(pair) = entry.as_array() else {
                continue;
            };
            let (Some(name), Some(tmpl)) = (
                pair.first()
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim),
                pair.get(1)
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim),
            ) else {
                continue;
            };
            if name.is_empty() || tmpl.is_empty() {
                continue;
            }
            let url = tmpl
                .replace("{id}", encoded)
                .replace("{id_unquoted}", decoded);
            if push_if_valid(out, Some(name.to_owned()), key, decoded.to_owned(), url) {
                added = true;
            }
        }
        added
    };

    for key in &ordered_keys {
        let val = &id_map[key];
        let decoded = val.replace('|', ",");
        let encoded_decoded = percent_encode_id(&decoded);
        let encoded = percent_encode_id(val);
        let custom_added = apply_rules(
            &mut results,
            rules.get(key.as_str()),
            key,
            &decoded,
            &encoded_decoded,
        );
        let builtin_added = if let Some((_, name, id_type, id_val, url)) =
            amazon_match.take_if(|(matched_key, ..)| matched_key == key)
        {
            push_if_valid(&mut results, Some(name), &id_type, id_val, url)
        } else {
            let builtin: Option<(Option<String>, String, String)> = match key.as_str() {
                "isbn" => Some((
                    Some(val.clone()),
                    val.clone(),
                    format!("https://www.worldcat.org/isbn/{encoded}"),
                )),
                "google" => Some((
                    Some("Google".to_owned()),
                    val.clone(),
                    format!("https://books.google.com/books?id={encoded}"),
                )),
                "doi" => Some((
                    Some("DOI".to_owned()),
                    val.clone(),
                    format!("https://dx.doi.org/{decoded}"),
                )),
                "arxiv" => Some((
                    Some("arXiv".to_owned()),
                    val.clone(),
                    format!("https://arxiv.org/abs/{encoded}"),
                )),
                "oclc" => Some((
                    Some("OCLC".to_owned()),
                    val.clone(),
                    format!("https://www.worldcat.org/oclc/{encoded}"),
                )),
                "issn" => check_issn(val).map(|issn| {
                    let url = format!("https://www.worldcat.org/issn/{issn}");
                    (Some(issn.clone()), issn, url)
                }),
                "edelweiss" => Some((
                    Some("Edelweiss".to_owned()),
                    val.clone(),
                    format!("https://www.edelweiss.plus/#sku={encoded}&page=1"),
                )),
                other if is_uri_or_url_key(other) => {
                    decode_identifier_url(val).map(|u| (None, u.clone(), u))
                }
                "http" | "https" if val.starts_with("//") => {
                    let u = format!("{key}:{}", val.replace('|', ","));
                    Some((None, u.clone(), u))
                }
                _ => None,
            };
            builtin.is_some_and(|(name, id_val, url)| {
                push_if_valid(&mut results, name, key, id_val, url)
            })
        };
        if !custom_added
            && !builtin_added
            && let Some(url) = decode_identifier_url(val)
        {
            push_if_valid(&mut results, None, key, url.clone(), url);
        }
        apply_rules(
            &mut results,
            rules.get("*"),
            key,
            &decoded,
            &encoded_decoded,
        );
    }

    if sort_results != "0" {
        let col = collator();
        results.sort_by(|a, b| compare_with(col.as_deref(), &a.0, &b.0));
    }

    results
        .into_iter()
        .map(|(name, id_type, id_val, url)| {
            format!(
                r#"<a href="{}" title="{}:{}">{}</a>"#,
                escape_xml(&url, true),
                escape_xml(&id_type, true),
                escape_xml(&id_val, true),
                escape_xml(&name, false),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn load_user_categories_json(
    conn: &rusqlite::Connection,
    root: Option<&Path>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    if let Ok(Some(raw)) = conn
        .query_row(
            "SELECT val FROM preferences WHERE key='user_categories'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&raw)
    {
        return Some(map);
    }
    let backup = root.and_then(crate::library::read_prefs_backup)?;
    backup
        .get("user_categories")
        .and_then(serde_json::Value::as_object)
        .cloned()
}

fn composite_string_contains(um: &serde_json::Value, rendered: &str, needle: &str) -> bool {
    let is_multiple = crate::custom::is_multiple_value(&um["is_multiple"])
        || crate::custom::is_multiple_value(&um["is_multiple2"]);
    if !is_multiple {
        return rendered == needle;
    }
    if um["display"]["is_names"] == true {
        return crate::split_authors(rendered)
            .iter()
            .any(|item| item == needle);
    }
    let sep = um["is_multiple"]["cache_to_list"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            um["is_multiple"]["ui_to_list"]
                .as_str()
                .filter(|s| !s.is_empty())
        })
        .or_else(|| um["is_multiple"].as_str().filter(|s| !s.is_empty()))
        .or_else(|| {
            um["is_multiple2"]["cache_to_list"]
                .as_str()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(",");
    rendered
        .split(sep)
        .map(str::trim)
        .any(|item| !item.is_empty() && item == needle)
}

fn metadata_field_contains_value(ctx: &Context<'_>, cat: &str, needle: &str) -> bool {
    let key = crate::links::CategoryTable::normalize_colname(cat);
    let composite_meta = ctx.metadata["user_metadata"]
        .get(&key)
        .filter(|d| d["datatype"] == "composite");
    match ctx.value_normalized(&key) {
        serde_json::Value::Array(arr) => arr.iter().any(|v| v.as_str() == Some(needle)),
        serde_json::Value::String(s) => {
            if let Some(um) = composite_meta {
                composite_string_contains(um, s, needle)
            } else {
                s == needle
            }
        }
        serde_json::Value::Number(n) => n.to_string() == needle,
        serde_json::Value::Bool(b) => {
            (*b && matches!(needle, "True" | "Yes" | "true"))
                || (!*b && matches!(needle, "False" | "No" | "false"))
        }
        serde_json::Value::Null => {
            let Some(um) = composite_meta else {
                return false;
            };
            let Ok(rendered) = (ctx.field)(&key) else {
                return false;
            };
            composite_string_contains(um, &rendered, needle)
        }
        _ => false,
    }
}

fn user_categories(ctx: &Context<'_>, db: Option<&rusqlite::Connection>) -> String {
    if let Some(val) = ctx.metadata.get("user_categories") {
        return match val {
            serde_json::Value::Array(items) => {
                let mut names: Vec<&str> = items.iter().filter_map(|v| v.as_str()).collect();
                let col = collator();
                names.sort_by(|a, b| compare_with(col.as_deref(), a, b));
                names.join(", ")
            }
            serde_json::Value::String(s) => s.clone(),
            _ => String::new(),
        };
    }
    let root = db_root(ctx, db);
    let Some(ucats) = with_db(ctx, db, |conn| {
        load_user_categories_json(conn, root.as_deref())
    })
    .flatten() else {
        return String::new();
    };
    let mut matched: Vec<String> = Vec::new();
    for (ucat_name, entries) in ucats {
        let Some(items) = entries.as_array() else {
            continue;
        };
        let has_match = items.iter().any(|entry| {
            let Some(tuple) = entry.as_array() else {
                return false;
            };
            let (Some(item_val), Some(cat)) = (
                tuple.first().and_then(serde_json::Value::as_str),
                tuple.get(1).and_then(serde_json::Value::as_str),
            ) else {
                return false;
            };
            metadata_field_contains_value(ctx, cat, item_val)
        });
        if has_match {
            matched.push(ucat_name);
        }
    }
    let col = collator();
    matched.sort_by(|a, b| compare_with(col.as_deref(), a, b));
    matched.join(", ")
}

#[derive(Clone)]
enum SortVal {
    Text(String),
    List(Vec<String>),
    Number(f64),
    Series(String, f64),
    Bool(u8),
    Date(i64),
}

impl SortVal {
    fn cmp_with(
        &self,
        other: &Self,
        col: Option<&icu_collator::CollatorBorrowed<'static>>,
    ) -> Ordering {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => compare_with(col, a, b),
            (Self::List(a), Self::List(b)) => {
                for (x, y) in a.iter().zip(b.iter()) {
                    let ord = compare_with(col, x, y);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.len().cmp(&b.len())
            }
            (Self::Number(a), Self::Number(b)) => a.total_cmp(b),
            (Self::Series(sa, ia), Self::Series(sb, ib)) => {
                compare_with(col, sa, sb).then_with(|| ia.total_cmp(ib))
            }
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Date(a), Self::Date(b)) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

fn normalize_sort_field(field: &str) -> String {
    let key = super::normalize_field_key(field);
    match key.as_str() {
        "author" => "authors".to_owned(),
        "tag" => "tags".to_owned(),
        "format" => "formats".to_owned(),
        "language" => "languages".to_owned(),
        _ => key,
    }
}

fn is_known_sort_field(columns: &[crate::custom::Column], field: &str) -> bool {
    let key = normalize_sort_field(field);
    matches!(
        key.as_str(),
        "title"
            | "sort"
            | "title_sort"
            | "authors"
            | "author_sort"
            | "au_map"
            | "series"
            | "series_index"
            | "series_sort"
            | "tags"
            | "publisher"
            | "languages"
            | "formats"
            | "rating"
            | "id"
            | "size"
            | "pages"
            | "uuid"
            | "path"
            | "comments"
            | "identifiers"
            | "cover"
            | "has_cover"
            | "timestamp"
            | "pubdate"
            | "last_modified"
            | "ondevice"
            | "marked"
            | "in_tag_browser"
    ) || columns.iter().any(|c| c.key == key)
        || key
            .strip_suffix("_index")
            .is_some_and(|base| columns.iter().any(|c| c.key == base && c.kind == "series"))
}

fn composite_sort_kind(col: &crate::custom::Column) -> Option<&str> {
    (col.kind == "composite")
        .then(|| col.display["composite_sort"].as_str())
        .flatten()
}

fn date_sort_timestamp(val: &serde_json::Value) -> i64 {
    val.as_str()
        .and_then(crate::composite::parse_calibre_datetime)
        .map_or(i64::MIN, |(dt, off)| {
            let utc = match off {
                Some(o) => dt - chrono::TimeDelta::seconds(i64::from(o.local_minus_utc())),
                None => dt,
            };
            utc.and_utc().timestamp()
        })
}

fn parse_composite_sort_number(val: &serde_json::Value) -> f64 {
    if let Some(n) = val.as_f64().filter(|n| n.is_finite()) {
        return n;
    }
    let Some(raw) = val.as_str() else {
        return 0.0;
    };
    let mut s = raw.trim();
    let mut mult = 1.0_f64;
    if let Some(without_b) = s.strip_suffix('B') {
        let suffix = without_b.chars().next_back().and_then(|c| {
            let exp = match c {
                'K' => 1_u32,
                'M' => 2,
                'G' => 3,
                'T' => 4,
                'P' => 5,
                'E' => 6,
                _ => return None,
            };
            Some((c, exp))
        });
        if let Some((c, exp)) = suffix {
            mult = (1_u64 << (10 * exp)) as f64;
            s = without_b.strip_suffix(c).unwrap_or(without_b).trim();
        } else {
            s = without_b.trim();
        }
    }
    s.replace(',', "")
        .parse::<f64>()
        .ok()
        .map(|n| n * mult)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

fn parse_composite_sort_bool(val: &serde_json::Value) -> u8 {
    // Calibre CompositeField.bool_sort_key uses force_to_bool + True < False < None (1 < 2 < 3).
    match val {
        serde_json::Value::Bool(true) => 1,
        serde_json::Value::Bool(false) => 2,
        serde_json::Value::Number(n) => {
            if n.as_f64().is_some_and(|x| x != 0.0) {
                1
            } else {
                2
            }
        }
        serde_json::Value::String(s) => {
            let lower = s.trim().to_ascii_lowercase();
            if lower.is_empty() {
                3
            } else if matches!(lower.as_str(), "true" | "yes" | "checked") {
                1
            } else if matches!(lower.as_str(), "false" | "no" | "unchecked") {
                2
            } else if let Ok(n) = lower.parse::<i64>() {
                if n != 0 { 1 } else { 2 }
            } else {
                3
            }
        }
        _ => 3,
    }
}

fn sort_key_for_field(
    meta: Option<&serde_json::Value>,
    columns: &[crate::custom::Column],
    field: &str,
    col: Option<&icu_collator::CollatorBorrowed<'static>>,
) -> SortVal {
    let key = normalize_sort_field(field);
    let key = key.as_str();
    let custom_col = columns.iter().find(|c| c.key == key);
    let custom_series_index = key
        .strip_suffix("_index")
        .is_some_and(|base| columns.iter().any(|c| c.key == base && c.kind == "series"));
    let Some(m) = meta else {
        return match key {
            "id" | "size" | "pages" | "rating" | "series_index" => SortVal::Number(0.0),
            "series" => SortVal::Series(String::new(), 0.0),
            "timestamp" | "pubdate" | "last_modified" => SortVal::Date(i64::MIN),
            "has_cover" | "cover" => SortVal::Bool(0),
            "tags" | "formats" | "languages" | "identifiers" => SortVal::List(Vec::new()),
            _ if custom_series_index
                || custom_col.is_some_and(|c| {
                    matches!(c.kind.as_str(), "int" | "float" | "rating")
                        || composite_sort_kind(c) == Some("number")
                }) =>
            {
                SortVal::Number(0.0)
            }
            _ if custom_col.is_some_and(|c| c.kind == "series") => {
                SortVal::Series(String::new(), 0.0)
            }
            _ if custom_col.is_some_and(|c| {
                c.kind == "datetime" || composite_sort_kind(c) == Some("date")
            }) =>
            {
                SortVal::Date(i64::MIN)
            }
            _ if custom_col
                .is_some_and(|c| c.kind == "bool" || composite_sort_kind(c) == Some("bool")) =>
            {
                SortVal::Bool(3)
            }
            _ if custom_col
                .is_some_and(|c| (c.kind == "composite" || c.kind == "text") && c.multiple) =>
            {
                SortVal::List(Vec::new())
            }
            _ => SortVal::Text(String::new()),
        };
    };
    match key {
        "title" | "sort" | "title_sort" => {
            let s = m["title_sort"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| m["title"].as_str())
                .unwrap_or_default();
            SortVal::Text(s.to_owned())
        }
        "authors" | "author_sort" => {
            let s = m["author_sort"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    m["authors"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" & ")
                        })
                        .unwrap_or_default()
                });
            SortVal::Text(s)
        }
        "series" => {
            let s = m["series_sort"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| m["series"].as_str())
                .unwrap_or_default();
            let idx = if s.is_empty() {
                0.0
            } else {
                m["series_index"].as_f64().unwrap_or(1.0)
            };
            SortVal::Series(s.to_owned(), idx)
        }
        "id" | "size" | "pages" | "rating" | "series_index" => {
            let n = if key == "series_index"
                && m["series"].as_str().is_none_or(|s| s.trim().is_empty())
            {
                0.0
            } else {
                m[key].as_f64().unwrap_or(0.0)
            };
            SortVal::Number(n)
        }
        "timestamp" | "pubdate" | "last_modified" => SortVal::Date(date_sort_timestamp(&m[key])),
        "has_cover" | "cover" => {
            let rank = match &m["has_cover"] {
                serde_json::Value::Bool(true) => 1,
                _ => 0,
            };
            SortVal::Bool(rank)
        }
        "tags" | "formats" => {
            let mut items: Vec<String> = m[key]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            items.sort_by(|a, b| compare_with(col, a, b));
            SortVal::List(items)
        }
        "languages" => {
            let mut items: Vec<String> = m["languages"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(language_display_name)
                        .collect()
                })
                .unwrap_or_default();
            items.sort_by(|a, b| compare_with(col, a, b));
            SortVal::List(items)
        }
        "identifiers" => {
            let mut items: Vec<String> = m["identifiers"]
                .as_object()
                .map(|obj| obj.keys().cloned().collect())
                .unwrap_or_default();
            items.sort_by(|a, b| compare_with(col, a, b));
            SortVal::List(items)
        }
        _ if custom_col.is_some_and(|c| composite_sort_kind(c) == Some("number")) => {
            SortVal::Number(parse_composite_sort_number(&m[key]))
        }
        _ if custom_series_index
            || custom_col
                .is_some_and(|c| matches!(c.kind.as_str(), "int" | "float" | "rating")) =>
        {
            SortVal::Number(m[key].as_f64().unwrap_or(0.0))
        }
        _ if custom_col.is_some_and(|c| c.kind == "series") => {
            let s = m[key].as_str().unwrap_or_default();
            let idx = if s.is_empty() {
                0.0
            } else {
                m[format!("{key}_index")].as_f64().unwrap_or(1.0)
            };
            let first_lang = m["languages"]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(serde_json::Value::as_str);
            SortVal::Series(crate::title_sort_for_language(s, first_lang), idx)
        }
        _ if custom_col
            .is_some_and(|c| c.kind == "datetime" || composite_sort_kind(c) == Some("date")) =>
        {
            SortVal::Date(date_sort_timestamp(&m[key]))
        }
        _ if custom_col.is_some_and(|c| composite_sort_kind(c) == Some("bool")) => {
            SortVal::Bool(parse_composite_sort_bool(&m[key]))
        }
        _ if custom_col.is_some_and(|c| c.kind == "bool") => {
            // Calibre multisort orders True < False < None.
            let rank = match &m[key] {
                serde_json::Value::Bool(true) => 1,
                serde_json::Value::Bool(false) => 2,
                _ => 3,
            };
            SortVal::Bool(rank)
        }
        _ if custom_col.is_some_and(|c| c.kind == "composite" && c.multiple) => {
            let col_def = custom_col.expect("checked above");
            let raw = m[key].as_str().unwrap_or_default();
            let mut items: Vec<String> = if col_def.display["is_names"] == true {
                bindery_formats::split_authors(raw)
            } else {
                raw.split(col_def.cache_separator())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            };
            items.sort_by(|a, b| compare_with(col, a, b));
            SortVal::List(items)
        }
        _ if custom_col.is_some_and(|c| c.kind == "text" && c.multiple) => {
            let col_def = custom_col.expect("checked above");
            let raw_items: Vec<String> = m[key]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if col_def.display["is_names"] == true {
                // Calibre fields.py: is_names preserves item order and compares author_to_author_sort.
                let items = raw_items
                    .into_iter()
                    .map(|name| crate::default_author_sort(&[name]))
                    .collect();
                SortVal::List(items)
            } else {
                let mut items = raw_items;
                items.sort_by(|a, b| compare_with(col, a, b));
                SortVal::List(items)
            }
        }
        _ => {
            let s = match &m[key] {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Array(arr) => {
                    let mut items: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                    items.sort_by(|a, b| compare_with(col, a, b));
                    items.join(", ")
                }
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => if *b { "Yes" } else { "No" }.to_owned(),
                _ => String::new(),
            };
            SortVal::Text(s)
        }
    }
}

fn sort_book_ids(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    book_ids_str: &str,
    rest: &[&str],
) -> Result<String> {
    if let Some(stored) = ctx.stored {
        stored.check_database_access("sort_book_ids")?;
    }
    if rest.len() < 2 {
        return Err("The sort_book_ids function requires at least 3 arguments".into());
    }
    if !rest.len().is_multiple_of(2) {
        return Err("The id and direction arguments must be in pairs".into());
    }
    let mut bids = Vec::new();
    for part in book_ids_str.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            let id: i64 = trimmed
                .parse()
                .map_err(|_| format!("sort_book_ids: invalid book id '{trimmed}'"))?;
            bids.push(id);
        }
    }
    if bids.is_empty() {
        return Ok(String::new());
    }
    let mut specs: Vec<(&str, bool)> = Vec::new();
    let mut seen_fields: HashSet<String> = HashSet::new();
    for [field, asc] in rest.as_chunks::<2>().0 {
        let norm = normalize_sort_field(field);
        if seen_fields.insert(norm) {
            specs.push((*field, *asc == "1"));
        }
    }
    let Some(sorted_ids) = with_db(ctx, db, |conn| -> Result<Vec<i64>> {
        let columns = crate::custom::columns(conn)?;
        for (field, _) in &specs {
            if !is_known_sort_field(&columns, field) {
                return Err(format!("sort_book_ids: unknown field '{field}'").into());
            }
        }
        let composite_sort_keys: Vec<String> = specs
            .iter()
            .map(|(field, _)| normalize_sort_field(field))
            .filter(|norm| {
                columns
                    .iter()
                    .any(|c| c.key == *norm && c.kind == "composite")
            })
            .collect();
        let need_defs = !composite_sort_keys.is_empty();
        let mut meta_map: HashMap<i64, Option<serde_json::Value>> = HashMap::new();
        for &id in &bids {
            meta_map.entry(id).or_insert_with(|| {
                let mut meta =
                    crate::read_metadata_fields_with_composites(conn, id, need_defs, false).ok()?;
                for key in &composite_sort_keys {
                    let rendered = crate::composite::format_metadata_field(
                        &meta,
                        &columns,
                        ctx.stored,
                        Some(conn),
                        key,
                    )
                    .unwrap_or_else(|e| format!("TEMPLATE ERROR {e}"));
                    meta[key] = serde_json::Value::String(rendered);
                }
                Some(meta)
            });
        }
        let col = collator();
        let keys: HashMap<i64, Vec<SortVal>> = meta_map
            .iter()
            .map(|(&id, meta)| {
                let row = specs
                    .iter()
                    .map(|(field, _)| {
                        sort_key_for_field(meta.as_ref(), &columns, field, col.as_deref())
                    })
                    .collect();
                (id, row)
            })
            .collect();
        let mut out = bids.clone();
        out.sort_by(|a, b| {
            let ka = &keys[a];
            let kb = &keys[b];
            for (i, &(_, asc)) in specs.iter().enumerate() {
                let ord = ka[i].cmp_with(&kb[i], col.as_deref());
                if ord != Ordering::Equal {
                    return if asc { ord } else { ord.reverse() };
                }
            }
            Ordering::Equal
        });
        Ok(out)
    })
    .transpose()?
    else {
        return Ok(String::new());
    };
    Ok(sorted_ids
        .into_iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(", "))
}

fn days_between(d1: &str, d2: &str) -> String {
    let (Some(a), Some(b)) = (template_datetime(d1), template_datetime(d2)) else {
        return String::new();
    };
    let days = (a - b).as_seconds_f64() / 86_400.0;
    format!("{days:.1}")
}

fn rating_to_stars(val: &str, half: Option<&str>) -> Result<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let n: f64 = trimmed
        .parse()
        .map_err(|_| "rating_to_stars: value must be a number")?;
    if !n.is_finite() || !(0.0..=5.0).contains(&n) {
        return Err("rating_to_stars: rating must be between 0 and 5".into());
    }
    if n == 0.0 {
        return Ok(String::new());
    }
    let use_half = half.is_some_and(|h| h.trim() == "1");
    if use_half {
        let halves = (n * 2.0).floor() as usize;
        let full = halves / 2;
        let has_half = halves % 2 == 1;
        let mut stars = "★".repeat(full);
        if has_half {
            stars.push('⯨');
        }
        Ok(stars)
    } else {
        Ok("★".repeat(n.floor() as usize))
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
    .filter(|&v| v >= 0)
    .map_or_else(|| "0".to_owned(), |v| v.to_string())
}

fn modulo(a: &str, b: &str) -> Result<String> {
    let divisor = number(b)?;
    if divisor == 0.0 {
        return Err("Modulo by zero in template".into());
    }
    // Python's remainder follows the sign of the divisor, then Calibre truncates to int.
    let r = number(a)? % divisor;
    let adjusted = if r != 0.0 && (r < 0.0) != (divisor < 0.0) {
        r + divisor
    } else {
        r
    };
    if !adjusted.is_finite() {
        return Err("Invalid modulo result in template".into());
    }
    Ok((adjusted.trunc() as i64).to_string())
}

pub(super) fn apply(
    ctx: &Context<'_>,
    db: Option<&rusqlite::Connection>,
    name: &str,
    args: &[String],
) -> Result<String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let value = match (name, args.as_slice()) {
        ("field_exists", [key]) => {
            let k = super::normalize_field_key(key);
            truth(
                !matches!(k.as_str(), "" | "isbn" | "user_metadata")
                    && (ctx.metadata.get(&k).is_some()
                        || ctx.metadata["user_metadata"].get(&k).is_some()),
            )
        }
        ("book_count", [query, _]) => search_library(ctx, db, query, None)?,
        ("book_values", [column, query, sep, _]) => {
            search_library(ctx, db, query, Some((column, sep)))?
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
        ("strcmpcase", [a, b, l, e, g]) => choose(compare_case(a, b), l, e, g).into(),
        ("strcat_max", [max, first, rest @ ..]) if rest.len().is_multiple_of(2) => {
            let limit = number(max)?.max(0.0) as usize;
            let mut out = (*first).to_owned();
            let mut len = out.chars().count();
            for [prefix, part] in rest.as_chunks::<2>().0 {
                if part.is_empty() {
                    continue;
                }
                let added = prefix.chars().count() + part.chars().count();
                if len.saturating_add(added) > limit {
                    break;
                }
                out.push_str(prefix);
                out.push_str(part);
                len += added;
            }
            out
        }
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
            .map(|(a, b)| format!("{} {}", b.trim(), a.trim()).trim().to_owned())
            .unwrap_or_else(|| s.trim().to_owned()),
        ("swap_around_articles", [s, sep]) => {
            let mut transformed: Vec<String> = if sep.is_empty() {
                let t = s.trim();
                if t.is_empty() {
                    Vec::new()
                } else {
                    vec![crate::title_sort(t).replace(',', ";")]
                }
            } else {
                list_items(s, sep)?
                    .map(|v| crate::title_sort(v).replace(',', ";"))
                    .collect()
            };
            let col = collator();
            transformed.sort_by(|a, b| compare_with(col.as_deref(), a, b));
            transformed.join(sep)
        }
        ("human_readable", [s]) => human_readable(s),
        ("list_union" | "merge_lists", [a, b, sep]) => {
            union_items(list_items(a, sep)?, list_items(b, sep)?, sep)
        }
        ("list_remove_duplicates", [list, sep]) => unique_items(list_items(list, sep)?, sep),
        ("list_intersection", [a, b, sep]) => list_filter_by_set(a, b, sep, true)?,
        ("list_difference", [a, b, sep]) => list_filter_by_set(a, b, sep, false)?,
        ("list_join", [with_sep, rest @ ..])
            if !rest.is_empty() && rest.len().is_multiple_of(2) =>
        {
            let mut positions = HashMap::new();
            let mut out = Vec::new();
            for [list, sep] in rest.as_chunks::<2>().0 {
                for item in list_items(list, sep)? {
                    let pos = *positions.entry(item.to_lowercase()).or_insert(out.len());
                    if pos == out.len() {
                        out.push(item);
                    } else {
                        out[pos] = item;
                    }
                }
            }
            out.join(with_sep)
        }
        ("list_count_matching" | "count_matching", [list, pattern, sep]) => {
            let re = regex(pattern)?;
            let mut count = 0usize;
            for item in list_items(list, sep)? {
                if re.is_match(item)? {
                    count += 1;
                }
            }
            count.to_string()
        }
        ("list_sort", [s, dir, sep]) => {
            let joiner = list_joiner(sep);
            let desc = dir.trim() != "0";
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
        ("format_date_field", [field_name, fmt]) => format_date_field(ctx, field_name, fmt)?,
        ("date_arithmetic", [date, calc_spec]) => date_arithmetic(date, calc_spec, None)?,
        ("date_arithmetic", [date, calc_spec, fmt]) => date_arithmetic(date, calc_spec, Some(fmt))?,
        ("format_duration", [val, tmpl]) => format_duration(val, tmpl, None)?,
        ("format_duration", [val, tmpl, largest]) => format_duration(val, tmpl, Some(largest))?,
        ("days_between", [d1, d2]) => days_between(d1, d2),
        ("today", []) => chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
        // Book / metadata / library helpers
        ("series_sort", []) => series_sort(ctx),
        ("has_cover", []) => if has_cover(ctx.value("has_cover")) {
            "Yes"
        } else {
            ""
        }
        .into(),
        ("booksize", []) => book_size(ctx.value("size")),
        ("rating_to_stars", [val, half]) => rating_to_stars(val, Some(half))?,
        ("language_codes", [s]) => s
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .filter_map(crate::languages::canonical)
            .collect::<Vec<_>>()
            .join(", "),
        ("language_strings", [s, _]) => s
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(language_display_name)
            .collect::<Vec<_>>()
            .join(", "),
        ("author_sorts", [val_sep]) => author_sorts(ctx, db, val_sep),
        ("author_links", [val_sep, pair_sep]) => author_links(ctx, db, val_sep, pair_sep),
        ("get_link", [field_name, field_value]) => with_db(ctx, db, |conn| {
            crate::links::get_on_db_exact(conn, field_name, field_value)
        })
        .transpose()?
        .flatten()
        .unwrap_or_default(),
        ("check_yes_no", [field_name, is_undef, is_false, is_true]) => {
            check_yes_no(ctx, field_name, is_undef, is_false, is_true)?
        }
        ("first_matching_cmp", all) => first_matching_cmp(all)?,
        ("list_count_field", [field_name]) => list_count_field(ctx, field_name)?,
        ("urls_from_identifiers", [identifiers, sort_results]) => {
            urls_from_identifiers(identifiers, sort_results)
        }
        ("approximate_formats", []) => approximate_formats(ctx, db),
        ("formats_modtimes", [date_fmt]) => formats_modtimes(ctx, db, date_fmt),
        ("formats_paths", []) => formats_paths(ctx, db, ","),
        ("formats_paths", [sep, ..]) => formats_paths(ctx, db, sep),
        ("formats_path_segments", [with_author, with_title, with_format, with_ext, sep]) => {
            formats_path_segments(ctx, db, with_author, with_title, with_format, with_ext, sep)
        }
        ("user_categories", []) => user_categories(ctx, db),
        ("sort_book_ids", [book_ids, rest @ ..]) => sort_book_ids(ctx, db, book_ids, rest)?,
        ("template", [tmpl]) => {
            let expanded = tmpl.replace("[[", "{").replace("]]", "}");
            ctx.render_with_db(&expanded, db)?
        }
        ("identifier_in_list", [val, id_name, found_val, not_found_val]) => {
            if match_identifier_in_list(val, id_name)?.is_some() {
                found_val
            } else {
                not_found_val
            }
            .to_string()
        }
        ("identifier_in_list", [val, id_name]) => {
            match_identifier_in_list(val, id_name)?.unwrap_or_default()
        }
        ("annotation_count", []) => {
            let n = annotation_count(ctx, db);
            if n > 0 { n.to_string() } else { String::new() }
        }
        ("virtual_libraries", []) => virtual_libraries(ctx, db),
        ("has_extra_files", []) => {
            let n = book_data_files(ctx, db, None)?.len();
            if n > 0 { n.to_string() } else { String::new() }
        }
        ("has_extra_files", [pattern]) => {
            let n = book_data_files(ctx, db, Some(pattern))?.len();
            if n > 0 { n.to_string() } else { String::new() }
        }
        ("extra_file_names", [sep]) => book_data_files(ctx, db, None)?.join(sep),
        ("extra_file_names", [sep, pattern]) => book_data_files(ctx, db, Some(pattern))?.join(sep),
        ("extra_file_size", [file_name]) => extra_file_size(ctx, db, file_name),
        ("extra_file_modtime", [file_name, fmt]) => extra_file_modtime(ctx, db, file_name, fmt),
        ("search_escape", [val]) => val.replace('\\', r"\\").replace('"', r#"\""#),
        ("range", xs) if !xs.is_empty() => {
            let values = eval_range_values(xs)?;
            let mut out = String::new();
            for (idx, n) in values.into_iter().enumerate() {
                if idx > 0 {
                    push_bounded(&mut out, ", ")?;
                }
                push_bounded(&mut out, &n.to_string())?;
            }
            out
        }
        ("width_from_pages", [val, rest @ ..]) => width_from_pages(val, rest)?,
        ("print", xs) => xs.first().copied().unwrap_or("").to_owned(),
        ("formats_sizes", []) => formats_sizes(ctx, db),
        ("current_library_name", []) => ctx
            .stored
            .and_then(|s| s.root())
            .and_then(|r| r.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned(),
        ("current_library_path", []) => ctx
            .stored
            .and_then(|s| s.root())
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ("reading_progress", [book_id, rest @ ..]) => reading_progress(ctx, db, book_id, rest)?,
        ("encode_for_url", [val, use_plus]) => {
            let plus = match *use_plus {
                "0" => true,
                "1" => false,
                _ => {
                    return Err(format!(
                        "encode_for_url: use_plus must be '0' or '1', got '{use_plus}'"
                    )
                    .into());
                }
            };
            encode_for_url(val, plus)
        }
        ("query_string", args) => query_string_triads(args)?,
        ("make_url", [path, pairs @ ..]) => {
            if !pairs.len().is_multiple_of(2) {
                return Err("make_url requires an odd number of arguments".into());
            }
            if pairs.len() < 2 {
                return Err("make_url requires at least 3 arguments".into());
            }
            let qs = build_query_string(pairs);
            format!("{path}?{qs}")
        }
        ("make_url_extended", [scheme, authority, path, rest @ ..]) => {
            make_url_extended(scheme, authority, path, rest)?
        }
        ("has_note", [field, item_val]) => {
            if item_val.is_empty() {
                let Some(book_id) = ctx.metadata.get("id").and_then(|v| v.as_i64()) else {
                    return Ok(String::new());
                };
                let values = with_db(ctx, db, |conn| {
                    crate::notes::book_values_with_notes_on_db(conn, book_id, field)
                })
                .transpose()?
                .unwrap_or_default();
                values.join(field_ui_separator(ctx, field))
            } else {
                truth(
                    with_db(ctx, db, |conn| {
                        crate::notes::has_note_on_db(conn, field, item_val)
                    })
                    .transpose()?
                    .unwrap_or(false),
                )
            }
        }
        ("get_note", [field, item_val, plain_text]) => {
            let note = with_db(ctx, db, |conn| {
                crate::notes::get_for_item_on_db_exact(conn, field, item_val)
            })
            .transpose()?
            .flatten();
            match note {
                None => String::new(),
                Some((doc, searchable)) => {
                    if *plain_text == "1" {
                        extract_note_plain_text(&doc, &searchable)
                    } else {
                        wrap_note_html(&doc)
                    }
                }
            }
        }
        // Lists
        ("in_list" | "list_contains", [val, sep, pairs @ .., default])
            if pairs.len() >= 2 && pairs.len().is_multiple_of(2) =>
        {
            in_list(val, sep, pairs, default)?
        }
        ("str_in_list", [val, sep, pairs @ .., default])
            if pairs.len() >= 2 && pairs.len().is_multiple_of(2) =>
        {
            str_in_list(val, sep, pairs, default)?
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
                apply_re_group(ctx, db, item, search, rest)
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
        ("list_split", [list, sep, _]) => items(list, sep)?
            .last()
            .map_or_else(String::new, |s| s.trim().to_owned()),
        ("subitems", [val, start, end]) => subitems(val, start, end, ".")?,
        ("subitems", [val, start, end, sep]) => subitems(val, start, end, sep)?,
        ("re_group", [val, pattern, rest @ ..]) => apply_re_group(ctx, db, val, pattern, rest)?,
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
        ("round", [x]) => fmt_num(number(x)?.round_ties_even()),
        ("fractional_part", [x]) => {
            let n = number(x)?;
            // Calibre uses math.modf, including signed zero for negative integers.
            float_text(if n.is_infinite() { 0.0 } else { n.fract() }.copysign(n))
        }
        ("mod", [a, b]) => modulo(a, b)?,
        _ => return Err(format!("Unsupported template function or argument count: {name}").into()),
    };
    Ok(value)
}

pub(crate) fn format_number_template(s: &str, fmt: &str) -> String {
    let trimmed = s.trim();
    let canonical = if let Ok(n) = trimmed.parse::<i128>() {
        n.to_string()
    } else if let Ok(n) = trimmed.parse::<f64>() {
        float_text(n)
    } else {
        return String::new();
    };
    let (prefix, spec, suffix) = if let Some((prefix, rest)) = fmt.split_once('{') {
        let Some((field, suffix)) = rest.split_once('}') else {
            return String::new();
        };
        let (index, spec) = field.split_once(':').unwrap_or((field, ""));
        if !matches!(index, "" | "0") {
            return String::new();
        }
        (prefix, spec, suffix)
    } else {
        ("", fmt, "")
    };
    match crate::export::display_value(spec, &canonical, true) {
        Ok(formatted) => format!("{prefix}{formatted}{suffix}"),
        Err(_) => String::new(),
    }
}
