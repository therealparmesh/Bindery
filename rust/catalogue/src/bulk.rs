//! Bulk metadata editing matching stock calibre's MetadataBulkDialog operations.
use crate::{Result, edit, metadata};
use regex::{Regex, RegexBuilder};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleCase {
    Title,
    Sentence,
    Upper,
    Lower,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverAction {
    Remove,
    Generate,
}

#[derive(Debug, Clone)]
pub struct SearchReplace {
    pub field: String,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BulkEdit {
    pub authors: Option<String>,
    pub author_sort: Option<String>,
    pub publisher: Option<String>,
    pub series: Option<String>,
    pub auto_number_series: bool,
    pub rating: Option<String>,
    pub languages: Option<String>,
    pub pubdate: Option<String>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
    pub clear_tags: bool,
    pub swap_title_author: bool,
    pub title_case: Option<TitleCase>,
    pub cover: Option<CoverAction>,
    pub custom: BTreeMap<String, String>,
    pub search_replace: Option<SearchReplace>,
}

#[derive(Debug, Clone, Default)]
pub struct BulkReport {
    pub updated: usize,
    pub errors: Vec<String>,
}

fn format_title_case(input: &str, mode: TitleCase) -> String {
    match mode {
        TitleCase::Upper => input.to_uppercase(),
        TitleCase::Lower => input.to_lowercase(),
        TitleCase::Sentence => {
            let lower = input.to_lowercase();
            let mut chars = lower.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
        TitleCase::Title => {
            let minor = [
                "a", "an", "and", "as", "at", "but", "by", "for", "if", "in", "nor", "of", "on",
                "or", "per", "the", "to", "vs", "via",
            ];
            let words: Vec<&str> = input.split_whitespace().collect();
            let last = words.len().saturating_sub(1);
            words
                .into_iter()
                .enumerate()
                .map(|(i, w)| {
                    let lower = w.to_lowercase();
                    if i > 0 && i < last && minor.contains(&lower.as_str()) {
                        lower
                    } else {
                        let mut chars = lower.chars();
                        match chars.next() {
                            Some(first) => {
                                first.to_uppercase().collect::<String>() + chars.as_str()
                            }
                            None => String::new(),
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

fn compile_sr(sr: &SearchReplace) -> Result<Regex> {
    if sr.search.is_empty() {
        return Err("Enter a search pattern.".into());
    }
    let pattern = if sr.regex {
        sr.search.clone()
    } else {
        regex::escape(&sr.search)
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!sr.case_sensitive)
        .build()
        .map_err(|e| format!("Invalid search pattern: {e}").into())
}

fn read_field_text(meta: &serde_json::Value, field: &str) -> String {
    let val = if let Some(custom) = meta.get("user_metadata").and_then(|u| u.get(field)) {
        custom.get("#value#").unwrap_or(&serde_json::Value::Null)
    } else {
        meta.get(field).unwrap_or(&serde_json::Value::Null)
    };
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => {
            let sep = if field == "authors" { " & " } else { ", " };
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(sep)
        }
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn apply_sr_value(re: &Regex, current: &str, sr: &SearchReplace) -> String {
    if sr.regex {
        re.replace_all(current, sr.replace.as_str()).into_owned()
    } else {
        re.replace_all(current, regex::NoExpand(sr.replace.as_str()))
            .into_owned()
    }
}

pub fn preview_search_replace(
    root: &Path,
    ids: &[i64],
    sr: &SearchReplace,
    limit: usize,
) -> Result<Vec<(i64, String, String)>> {
    let re = compile_sr(sr)?;
    let mut rows = Vec::new();
    for &id in ids.iter().take(limit) {
        let meta = metadata(root, id)?;
        let before = read_field_text(&meta, &sr.field);
        let after = apply_sr_value(&re, &before, sr);
        rows.push((id, before, after));
    }
    Ok(rows)
}

pub fn apply(root: &Path, ids: &[i64], spec: &BulkEdit) -> Result<BulkReport> {
    let compiled_sr = spec.search_replace.as_ref().map(compile_sr).transpose()?;
    let mut report = BulkReport::default();
    let mut next_series = 1.0f64;

    for &id in ids {
        let meta = match metadata(root, id) {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        let mut fields = BTreeMap::<String, String>::new();

        if spec.swap_title_author {
            let cur_title = read_field_text(&meta, "title");
            let cur_authors = read_field_text(&meta, "authors");
            if !cur_authors.trim().is_empty() {
                fields.insert("title".into(), cur_authors);
                fields.insert("authors".into(), cur_title);
            }
        }
        if let Some(mode) = spec.title_case {
            let base = fields
                .get("title")
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, "title"));
            fields.insert("title".into(), format_title_case(&base, mode));
        }
        if let Some(authors) = &spec.authors {
            fields.insert("authors".into(), authors.clone());
        }
        if let Some(author_sort) = &spec.author_sort {
            fields.insert("author_sort".into(), author_sort.clone());
        }
        if let Some(publisher) = &spec.publisher {
            fields.insert("publisher".into(), publisher.clone());
        }
        if let Some(series) = &spec.series {
            fields.insert("series".into(), series.clone());
            if spec.auto_number_series && !series.trim().is_empty() {
                fields.insert("series_index".into(), next_series.to_string());
                next_series += 1.0;
            }
        }
        if let Some(rating) = &spec.rating {
            fields.insert("rating".into(), rating.clone());
        }
        if let Some(languages) = &spec.languages {
            fields.insert("languages".into(), languages.clone());
        }
        if let Some(pubdate) = &spec.pubdate {
            fields.insert("pubdate".into(), pubdate.clone());
        }
        if spec.clear_tags || !spec.add_tags.is_empty() || !spec.remove_tags.is_empty() {
            let mut tags: Vec<String> = if spec.clear_tags {
                Vec::new()
            } else {
                meta["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            };
            if !spec.remove_tags.is_empty() {
                tags.retain(|t| {
                    !spec
                        .remove_tags
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(t.trim()))
                });
            }
            for add in &spec.add_tags {
                let trimmed = add.trim();
                if !trimmed.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(trimmed)) {
                    tags.push(trimmed.to_owned());
                }
            }
            fields.insert("tags".into(), tags.join(", "));
        }
        for (k, v) in &spec.custom {
            fields.insert(k.clone(), v.clone());
        }
        if let (Some(sr), Some(re)) = (&spec.search_replace, &compiled_sr) {
            let base = fields
                .get(&sr.field)
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, &sr.field));
            let replaced = apply_sr_value(re, &base, sr);
            if replaced != base {
                fields.insert(sr.field.clone(), replaced);
            }
        }

        let cover_bytes = match spec.cover {
            Some(CoverAction::Remove) => Some(None),
            Some(CoverAction::Generate) => {
                let title = fields
                    .get("title")
                    .cloned()
                    .unwrap_or_else(|| read_field_text(&meta, "title"));
                let authors = fields
                    .get("authors")
                    .cloned()
                    .unwrap_or_else(|| read_field_text(&meta, "authors"));
                match bindery_formats::cover::generate(&title, &authors) {
                    Ok(img) => {
                        let mut buf = std::io::Cursor::new(Vec::new());
                        if let Err(e) = img.write_to(&mut buf, image::ImageFormat::Jpeg) {
                            report.errors.push(format!("Book #{id}: {e}"));
                            continue;
                        }
                        Some(Some(buf.into_inner()))
                    }
                    Err(e) => {
                        report.errors.push(format!("Book #{id}: {e}"));
                        continue;
                    }
                }
            }
            None => None,
        };

        if fields.is_empty() && cover_bytes.is_none() {
            continue;
        }
        let cover_arg = cover_bytes.as_ref().map(|opt| opt.as_deref());
        match edit(root, id, &fields, cover_arg) {
            Ok(()) => report.updated += 1,
            Err(e) => report.errors.push(format!("Book #{id}: {e}")),
        }
    }

    Ok(report)
}

#[derive(Debug, Clone, Default)]
pub struct MergeReport {
    pub merged_books: usize,
    pub added_formats: usize,
    pub removed_books: usize,
}

/// Merge `source_ids` into `target_id` matching stock calibre's Merge Book Records:
/// - Keeps target's populated scalar fields and fills missing ones from sources
/// - Unions tags and identifiers (target wins on duplicate identifier keys)
/// - Appends distinct non-empty descriptions
/// - Attaches missing formats from sources without overwriting target's formats
/// - Copies cover from the first source that has one if target has none
/// - Optionally moves merged source books to the library trash (`delete_others`)
pub fn merge_books(
    root: &Path,
    target_id: i64,
    source_ids: &[i64],
    delete_others: bool,
) -> Result<MergeReport> {
    let sources: Vec<i64> = source_ids
        .iter()
        .copied()
        .filter(|&id| id != target_id)
        .collect();
    if sources.is_empty() {
        return Err("Select at least two distinct books to merge.".into());
    }

    let lib = crate::library::Library::open(root)?;
    let target_book = lib
        .books
        .iter()
        .find(|b| b.id == target_id)
        .ok_or("Target book not found in library")?
        .clone();
    let target_meta = metadata(root, target_id)?;

    let mut fields = BTreeMap::<String, String>::new();
    let mut tags: Vec<String> = target_meta["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut ids_map = BTreeMap::<String, String>::new();
    if let Some(obj) = target_meta["identifiers"].as_object() {
        for (k, v) in obj {
            if let Some(val) = v.as_str()
                && !val.trim().is_empty()
            {
                ids_map.insert(k.to_lowercase(), val.trim().to_owned());
            }
        }
    }
    let mut comments = read_field_text(&target_meta, "comments");
    let mut publisher = read_field_text(&target_meta, "publisher");
    let mut series = read_field_text(&target_meta, "series");
    let mut series_index = read_field_text(&target_meta, "series_index");
    let mut languages = read_field_text(&target_meta, "languages");
    let mut pubdate = read_field_text(&target_meta, "pubdate");
    if pubdate.starts_with("0101-") {
        pubdate.clear();
    }
    let mut rating = target_meta["rating"].as_f64().unwrap_or(0.0);
    let mut existing_formats: std::collections::BTreeSet<String> = target_book
        .formats
        .iter()
        .map(|f| f.name.to_ascii_uppercase())
        .collect();
    let mut cover_bytes: Option<Vec<u8>> = None;
    let target_has_cover = target_book.cover(root).is_some();

    let mut formats_to_attach = Vec::new();
    let mut report = MergeReport::default();

    for &src_id in &sources {
        let Some(src_book) = lib.books.iter().find(|b| b.id == src_id) else {
            continue;
        };
        let src_meta = metadata(root, src_id)?;
        report.merged_books += 1;

        for t in src_meta["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            let trimmed = t.trim();
            if !trimmed.is_empty() && !tags.iter().any(|e| e.eq_ignore_ascii_case(trimmed)) {
                tags.push(trimmed.to_owned());
            }
        }
        if let Some(obj) = src_meta["identifiers"].as_object() {
            for (k, v) in obj {
                if let Some(val) = v.as_str()
                    && !val.trim().is_empty()
                {
                    ids_map
                        .entry(k.to_lowercase())
                        .or_insert_with(|| val.trim().to_owned());
                }
            }
        }
        let src_comments = read_field_text(&src_meta, "comments");
        if !src_comments.trim().is_empty() && !comments.contains(src_comments.trim()) {
            if comments.trim().is_empty() {
                comments = src_comments;
            } else {
                comments.push_str("\n\n");
                comments.push_str(&src_comments);
            }
        }
        if publisher.trim().is_empty() {
            let p = read_field_text(&src_meta, "publisher");
            if !p.trim().is_empty() {
                publisher = p;
            }
        }
        if series.trim().is_empty() {
            let s = read_field_text(&src_meta, "series");
            if !s.trim().is_empty() {
                series = s;
                let si = read_field_text(&src_meta, "series_index");
                if !si.trim().is_empty() {
                    series_index = si;
                }
            }
        }
        if languages.trim().is_empty() {
            let l = read_field_text(&src_meta, "languages");
            if !l.trim().is_empty() {
                languages = l;
            }
        }
        if pubdate.trim().is_empty() {
            let pd = read_field_text(&src_meta, "pubdate");
            if !pd.trim().is_empty() && !pd.starts_with("0101-") {
                pubdate = pd;
            }
        }
        if rating <= 0.0 {
            let sr = src_meta["rating"].as_f64().unwrap_or(0.0);
            if sr > 0.0 {
                rating = sr;
            }
        }
        if !target_has_cover
            && cover_bytes.is_none()
            && let Some(cpath) = src_book.cover(root)
            && let Ok(bytes) = std::fs::read(cpath)
        {
            cover_bytes = Some(bytes);
        }
        for fmt in &src_book.formats {
            let upper = fmt.name.to_ascii_uppercase();
            if !existing_formats.contains(&upper)
                && let Ok(path) = src_book.file(root, fmt)
            {
                existing_formats.insert(upper);
                formats_to_attach.push(path);
            }
        }
    }

    fields.insert("tags".into(), tags.join(", "));
    fields.insert(
        "identifiers".into(),
        ids_map
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    if !comments.trim().is_empty() {
        fields.insert("comments".into(), comments);
    }
    if !publisher.trim().is_empty() {
        fields.insert("publisher".into(), publisher);
    }
    if !series.trim().is_empty() {
        fields.insert("series".into(), series);
        if !series_index.trim().is_empty() {
            fields.insert("series_index".into(), series_index);
        }
    }
    if !languages.trim().is_empty() {
        fields.insert("languages".into(), languages);
    }
    if !pubdate.trim().is_empty() {
        fields.insert("pubdate".into(), pubdate);
    }
    if rating > 0.0 {
        fields.insert("rating".into(), rating.to_string());
    }

    let cover_opt = cover_bytes.as_deref().map(Some);
    edit(root, target_id, &fields, cover_opt)?;

    for path in formats_to_attach {
        crate::attach_format(root, target_id, &path, false)?;
        report.added_formats += 1;
    }

    for &src_id in &sources {
        if lib.books.iter().any(|b| b.id == src_id) {
            copy_data_files(root, src_id, root, target_id)?;
        }
    }

    if delete_others {
        for &src_id in &sources {
            if lib.books.iter().any(|b| b.id == src_id) {
                crate::remove(root, src_id)?;
                report.removed_books += 1;
            }
        }
    }

    Ok(report)
}

fn copy_data_files(src_root: &Path, src_id: i64, dst_root: &Path, dst_id: i64) -> Result<()> {
    let entries = {
        let src_data = crate::data_files::BookData::open(src_root, src_id)?;
        let list = src_data.list()?;
        let mut blobs = Vec::with_capacity(list.len());
        for entry in list {
            let mut bytes = Vec::new();
            src_data.get(&entry.name, &mut bytes)?;
            blobs.push((entry.name, bytes));
        }
        blobs
    };
    if entries.is_empty() {
        return Ok(());
    }
    let dst_data = crate::data_files::BookData::open(dst_root, dst_id)?;
    for (name, bytes) in entries {
        let _ = dst_data.attach(&name, std::io::Cursor::new(bytes), false)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct EmbedReport {
    pub updated_formats: usize,
    pub skipped_formats: usize,
    pub errors: Vec<String>,
}

/// Write each book's current library metadata and cover directly into its stored writable formats
/// (matching calibre's Embed Metadata action) via crash-safe journaled replacement.
pub fn embed_metadata(root: &Path, ids: &[i64]) -> Result<EmbedReport> {
    let lib = crate::library::Library::open(root)?;
    let mut report = EmbedReport::default();
    let temp = tempfile::tempdir()?;

    for &id in ids {
        let Some(book) = lib.books.iter().find(|b| b.id == id) else {
            continue;
        };
        for fmt in &book.formats {
            let Ok(src) = book.file(root, fmt) else {
                report.skipped_formats += 1;
                continue;
            };
            if !crate::conversion::can_embed(&src) {
                report.skipped_formats += 1;
                continue;
            }
            let ext = fmt.name.to_ascii_lowercase();
            let staged = temp.path().join(format!("embed-{id}-{ext}.{ext}"));
            if let Err(e) = std::fs::copy(&src, &staged) {
                report
                    .errors
                    .push(format!("Book #{id} ({}): {e}", fmt.name));
                continue;
            }
            match crate::conversion::embed(root, id, &staged)
                .and_then(|()| crate::attach_format(root, id, &staged, true))
            {
                Ok(()) => report.updated_formats += 1,
                Err(e) => report
                    .errors
                    .push(format!("Book #{id} ({}): {e}", fmt.name)),
            }
            let _ = std::fs::remove_file(&staged);
        }
    }
    Ok(report)
}

#[derive(Debug, Clone, Default)]
pub struct CopyReport {
    pub copied_books: usize,
    pub deleted_books: usize,
    pub errors: Vec<String>,
}

/// Copy (or move when `delete_after` is true) books with all formats, metadata, and cover art
/// from `src_root` into another existing calibre library at `dst_root`.
pub fn copy_to_library(
    src_root: &Path,
    dst_root: &Path,
    ids: &[i64],
    delete_after: bool,
) -> Result<CopyReport> {
    let src_canon = src_root.canonicalize()?;
    let dst_canon = dst_root.canonicalize()?;
    if src_canon == dst_canon {
        return Err("Choose a different calibre library folder as the destination.".into());
    }
    if !dst_canon.join("metadata.db").is_file() {
        return Err("Destination folder is not a calibre library (missing metadata.db).".into());
    }

    let src_lib = crate::library::Library::open(&src_canon)?;
    let dst_lib = crate::library::Library::open(&dst_canon)?;
    let shared_custom: Vec<String> = src_lib
        .custom_columns
        .iter()
        .filter(|sc| {
            sc.kind != "composite"
                && dst_lib
                    .custom_columns
                    .iter()
                    .any(|dc| dc.key == sc.key && dc.kind == sc.kind)
        })
        .map(|sc| sc.key.clone())
        .collect();
    let mut report = CopyReport::default();

    for &id in ids {
        let Some(book) = src_lib.books.iter().find(|b| b.id == id) else {
            continue;
        };
        let meta = match metadata(&src_canon, id) {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        let mut fields = BTreeMap::<String, String>::new();
        for key in [
            "publisher",
            "series",
            "series_index",
            "comments",
            "title_sort",
            "author_sort",
        ] {
            let v = read_field_text(&meta, key);
            if !v.trim().is_empty() {
                fields.insert(key.into(), v);
            }
        }
        let pd = read_field_text(&meta, "pubdate");
        if !pd.trim().is_empty() && !pd.starts_with("0101-") {
            fields.insert("pubdate".into(), pd);
        }
        for key in ["tags", "languages"] {
            let v = read_field_text(&meta, key);
            if !v.trim().is_empty() {
                fields.insert(key.into(), v);
            }
        }
        if let Some(r) = meta["rating"].as_f64().filter(|&v| v > 0.0) {
            fields.insert("rating".into(), r.to_string());
        }
        if let Some(obj) = meta["identifiers"].as_object() {
            let pairs: Vec<String> = obj
                .iter()
                .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?.trim())))
                .collect();
            if !pairs.is_empty() {
                fields.insert("identifiers".into(), pairs.join(", "));
            }
        }
        for key in &shared_custom {
            let v = read_field_text(&meta, key);
            if !v.trim().is_empty() {
                fields.insert(key.clone(), v);
            }
        }
        let cover = book.cover(&src_canon).and_then(|p| std::fs::read(p).ok());
        let import = crate::Import {
            title: book.title.clone(),
            authors: book.authors.clone(),
            fields,
            cover,
        };
        let format_paths: Vec<std::path::PathBuf> = book
            .formats
            .iter()
            .filter_map(|f| book.file(&src_canon, f).ok())
            .collect();
        let first_file = format_paths.first().map(std::path::PathBuf::as_path);
        let new_id = match crate::add_checked(&dst_canon, first_file, &import, true) {
            Ok(Some(nid)) => nid,
            Ok(None) => {
                report.errors.push(format!("Book #{id}: skipped duplicate"));
                continue;
            }
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        let mut attach_ok = true;
        for extra_file in format_paths.iter().skip(1) {
            if let Err(e) = crate::attach_format(&dst_canon, new_id, extra_file, false) {
                report.errors.push(format!("Book #{id}: {e}"));
                attach_ok = false;
            }
        }
        if let Err(e) = copy_data_files(&src_canon, id, &dst_canon, new_id) {
            report.errors.push(format!("Book #{id} data: {e}"));
        }
        report.copied_books += 1;
        if delete_after && attach_ok {
            match crate::remove(&src_canon, id) {
                Ok(()) => report.deleted_books += 1,
                Err(e) => report.errors.push(format!("Book #{id} remove: {e}")),
            }
        }
    }
    Ok(report)
}

/// Globally rename (or delete when `new_value` is `None` or blank) a category value across
/// every matching book in the library (`authors`, `series`, `tags`, or `publisher`).
pub fn rename_category(
    root: &Path,
    field: &str,
    old_value: &str,
    new_value: Option<&str>,
) -> Result<usize> {
    let old = old_value.trim();
    if old.is_empty() {
        return Err("Choose an existing category value.".into());
    }
    let replacement = new_value.map(str::trim).filter(|s| !s.is_empty());
    if replacement == Some(old) {
        return Ok(0);
    }
    if !matches!(field, "authors" | "series" | "tags" | "publisher") {
        return Err(format!("Unsupported category field: {field}").into());
    }
    let lib = crate::library::Library::open(root)?;
    let mut updated = 0usize;

    for book in &lib.books {
        let mut fields = BTreeMap::<String, String>::new();
        match field {
            "authors" => {
                if !book.authors.iter().any(|a| a.eq_ignore_ascii_case(old)) {
                    continue;
                }
                let mut next = Vec::new();
                for a in &book.authors {
                    if a.eq_ignore_ascii_case(old) {
                        if let Some(rep) = replacement
                            && !next.iter().any(|e: &String| e.eq_ignore_ascii_case(rep))
                        {
                            next.push(rep.to_owned());
                        }
                    } else if !next.iter().any(|e| e.eq_ignore_ascii_case(a)) {
                        next.push(a.clone());
                    }
                }
                if next.is_empty() {
                    next.push("Unknown".into());
                }
                let joined = next
                    .into_iter()
                    .map(|a| a.replace('&', "&&"))
                    .collect::<Vec<_>>()
                    .join(" & ");
                fields.insert("authors".into(), joined);
            }
            "tags" => {
                if !book.tags.iter().any(|t| t.eq_ignore_ascii_case(old)) {
                    continue;
                }
                let mut next = Vec::new();
                for t in &book.tags {
                    if t.eq_ignore_ascii_case(old) {
                        if let Some(rep) = replacement
                            && !next.iter().any(|e: &String| e.eq_ignore_ascii_case(rep))
                        {
                            next.push(rep.to_owned());
                        }
                    } else if !next.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                        next.push(t.clone());
                    }
                }
                fields.insert("tags".into(), next.join(", "));
            }
            "series" => {
                if !book
                    .series
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(old))
                {
                    continue;
                }
                fields.insert("series".into(), replacement.unwrap_or_default().to_owned());
            }
            "publisher" => {
                let has_pub = book
                    .extra
                    .get("publisher")
                    .and_then(|v| v.first())
                    .is_some_and(|p| p.eq_ignore_ascii_case(old));
                if !has_pub {
                    continue;
                }
                fields.insert(
                    "publisher".into(),
                    replacement.unwrap_or_default().to_owned(),
                );
            }
            _ => unreachable!(),
        }
        edit(root, book.id, &fields, None)?;
        updated += 1;
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_case_handles_minor_words_and_edges() {
        assert_eq!(
            format_title_case("the lord of the rings", TitleCase::Title),
            "The Lord of the Rings"
        );
        assert_eq!(
            format_title_case("THE SEA AND THE STARS", TitleCase::Sentence),
            "The sea and the stars"
        );
    }
}
