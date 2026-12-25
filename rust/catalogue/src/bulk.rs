//! Bulk metadata editing matching stock calibre's MetadataBulkDialog operations.
use crate::{Result, edit, metadata, metadata_with_definitions};
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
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
    FromEbook,
    Trim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplaceMode {
    #[default]
    Replace,
    Prepend,
    Append,
}

#[derive(Debug, Clone)]
pub struct SearchReplace {
    pub field: String,
    pub destination: Option<String>,
    pub mode: ReplaceMode,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BulkEdit {
    pub authors: Option<String>,
    pub author_sort: Option<String>,
    pub auto_author_sort: bool,
    pub auto_title_sort: bool,
    pub publisher: Option<String>,
    pub clear_publisher: bool,
    pub series: Option<String>,
    pub clear_series: bool,
    pub auto_number_series: bool,
    pub series_start: Option<f64>,
    pub series_step: Option<f64>,
    pub rating: Option<String>,
    pub languages: Option<String>,
    pub clear_languages: bool,
    pub pubdate: Option<String>,
    pub clear_pubdate: bool,
    pub clear_comments: bool,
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

pub(crate) fn format_title_case(input: &str, mode: TitleCase) -> String {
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
    let val = meta
        .get(field)
        .or_else(|| {
            meta.get("user_metadata")
                .and_then(|u| u.get(field))
                .and_then(|c| c.get("#value#"))
        })
        .unwrap_or(&serde_json::Value::Null);
    let val = if val.get("__class__").is_some() {
        val.get("__value__").unwrap_or(val)
    } else {
        val
    };
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => {
            let is_names = meta
                .get("user_metadata")
                .and_then(|u| u.get(field))
                .is_some_and(|c| c["display"]["is_names"] == true);
            let escape_amp = field == "authors" || is_names;
            let vals = items.iter().filter_map(serde_json::Value::as_str);
            if escape_amp {
                bindery_formats::join_authors(vals)
            } else {
                vals.collect::<Vec<_>>().join(", ")
            }
        }
        serde_json::Value::Object(map) if field == "identifiers" => map
            .iter()
            .filter_map(|(k, v)| Some(format!("{k}:{}", v.as_str()?)))
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn field_list_separator<'a>(meta: &'a serde_json::Value, field: &str) -> Option<&'a str> {
    match field {
        "tags" | "languages" | "identifiers" => Some(", "),
        "authors" => Some(" & "),
        _ => {
            let custom = meta.get("user_metadata").and_then(|u| u.get(field))?;
            if let Some(sep) = custom
                .get("is_multiple")
                .and_then(|m| m.get("list_to_ui"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Some(sep);
            }
            if meta.get(field).is_some_and(serde_json::Value::is_array)
                || custom
                    .get("#value#")
                    .is_some_and(serde_json::Value::is_array)
            {
                return Some(if custom["display"]["is_names"] == true {
                    " & "
                } else {
                    ", "
                });
            }
            None
        }
    }
}

fn combine_sr_target(
    existing: &str,
    produced: &str,
    mode: ReplaceMode,
    sep: Option<&str>,
) -> String {
    let sep = sep.unwrap_or("");
    match mode {
        ReplaceMode::Replace => produced.to_owned(),
        ReplaceMode::Prepend => {
            if existing.is_empty() {
                produced.to_owned()
            } else if produced.is_empty() {
                existing.to_owned()
            } else {
                format!("{produced}{sep}{existing}")
            }
        }
        ReplaceMode::Append => {
            if existing.is_empty() {
                produced.to_owned()
            } else if produced.is_empty() {
                existing.to_owned()
            } else {
                format!("{existing}{sep}{produced}")
            }
        }
    }
}

fn sr_target_field(sr: &SearchReplace) -> &str {
    sr.destination
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&sr.field)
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
    let dest = sr_target_field(sr);
    crate::journal::recover(root)?;
    let mut db = crate::connect_read(root)?;
    let tx = db.transaction()?;
    let mut rows = Vec::new();
    for &id in ids.iter().take(limit) {
        let meta = crate::read_metadata_fields(&tx, id, true)?;
        let src_val = read_field_text(&meta, &sr.field);
        let dest_before = read_field_text(&meta, dest);
        let dest_sep = field_list_separator(&meta, dest);
        let produced = apply_sr_value(&re, &src_val, sr);
        let after = if dest == sr.field && sr.mode == ReplaceMode::Replace {
            produced
        } else if re.is_match(&src_val) {
            combine_sr_target(&dest_before, &produced, sr.mode, dest_sep)
        } else {
            dest_before.clone()
        };
        rows.push((id, dest_before, after));
    }
    tx.commit()?;
    Ok(rows)
}

fn trim_cover_bytes(raw: &[u8]) -> Result<Option<Vec<u8>>> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    let mut decoder = ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let Some(cropped) = bindery_formats::cover::trim(&image) else {
        return Ok(None);
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    cropped
        .into_rgb8()
        .write_to(&mut buf, image::ImageFormat::Jpeg)?;
    Ok(Some(buf.into_inner()))
}

pub fn apply(root: &Path, ids: &[i64], spec: &BulkEdit) -> Result<BulkReport> {
    let compiled_sr = spec.search_replace.as_ref().map(compile_sr).transpose()?;
    let mut report = BulkReport::default();
    let mut next_series = spec.series_start.filter(|v| v.is_finite()).unwrap_or(1.0);
    let step = spec.series_step.filter(|v| v.is_finite()).unwrap_or(1.0);
    let needs_library = matches!(spec.cover, Some(CoverAction::FromEbook | CoverAction::Trim));
    let lib = if needs_library {
        Some(crate::library::Library::open(root)?)
    } else {
        None
    };
    let input_order = if matches!(spec.cover, Some(CoverAction::FromEbook)) {
        crate::preferences::input_format_order()
    } else {
        Vec::new()
    };

    for &id in ids {
        let meta = match metadata_with_definitions(root, id, true) {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        let mut fields = BTreeMap::<String, String>::new();

        if spec.swap_title_author {
            let cur_title = read_field_text(&meta, "title");
            let cur_authors = meta["authors"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(" & ");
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
        if spec.clear_publisher {
            fields.insert("publisher".into(), String::new());
        } else if let Some(publisher) = &spec.publisher {
            fields.insert("publisher".into(), publisher.clone());
        }
        if spec.clear_series {
            fields.insert("series".into(), String::new());
        } else if let Some(series) = &spec.series {
            fields.insert("series".into(), series.clone());
            if spec.auto_number_series && !series.trim().is_empty() {
                fields.insert("series_index".into(), next_series.to_string());
                next_series += step;
            }
        }
        if let Some(rating) = &spec.rating {
            fields.insert("rating".into(), rating.clone());
        }
        if spec.clear_languages {
            fields.insert("languages".into(), String::new());
        } else if let Some(languages) = &spec.languages {
            fields.insert("languages".into(), languages.clone());
        }
        if spec.clear_pubdate {
            fields.insert("pubdate".into(), String::new());
        } else if let Some(pubdate) = &spec.pubdate {
            fields.insert("pubdate".into(), pubdate.clone());
        }
        if spec.clear_comments {
            fields.insert("comments".into(), String::new());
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
                let remove_lower: Vec<String> = spec
                    .remove_tags
                    .iter()
                    .map(|r| r.trim().to_lowercase())
                    .collect();
                tags.retain(|t| {
                    let t_lower = t.trim().to_lowercase();
                    !remove_lower.iter().any(|r| r == &t_lower)
                });
            }
            for add in &spec.add_tags {
                let trimmed = add.trim();
                let trimmed_lower = trimmed.to_lowercase();
                if !trimmed.is_empty() && !tags.iter().any(|t| t.to_lowercase() == trimmed_lower) {
                    tags.push(trimmed.to_owned());
                }
            }
            fields.insert("tags".into(), tags.join(", "));
        }
        for (k, v) in &spec.custom {
            fields.insert(k.clone(), v.clone());
        }
        if let (Some(sr), Some(re)) = (&spec.search_replace, &compiled_sr) {
            let dest = sr_target_field(sr);
            let src_val = fields
                .get(&sr.field)
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, &sr.field));
            let dest_before = fields
                .get(dest)
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, dest));
            if re.is_match(&src_val) {
                let produced = apply_sr_value(re, &src_val, sr);
                let dest_sep = field_list_separator(&meta, dest);
                let final_val = if dest == sr.field && sr.mode == ReplaceMode::Replace {
                    produced
                } else {
                    combine_sr_target(&dest_before, &produced, sr.mode, dest_sep)
                };
                if final_val != dest_before {
                    fields.insert(dest.to_owned(), final_val);
                }
            }
        }
        if spec.auto_title_sort {
            let title = fields
                .get("title")
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, "title"));
            let lang_text = fields
                .get("languages")
                .cloned()
                .unwrap_or_else(|| read_field_text(&meta, "languages"));
            let lang = lang_text
                .split(',')
                .map(str::trim)
                .filter_map(crate::languages::canonical)
                .find(|c| !matches!(*c, "und" | "zxx" | "mis" | "mul"));
            fields.insert(
                "title_sort".into(),
                crate::title_order::TitleOrder::for_language(lang).sort(&title),
            );
        }
        if spec.auto_author_sort && spec.author_sort.is_none() {
            let authors_vec: Vec<String> = if let Some(raw) = fields.get("authors") {
                bindery_formats::split_authors(raw)
            } else {
                meta["authors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            };
            let computed = crate::metadata::sort_authors(root, &authors_vec)
                .unwrap_or_else(|_| crate::default_author_sort(&authors_vec));
            fields.insert("author_sort".into(), computed);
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
                    .map(|raw| bindery_formats::split_authors(raw).join(" & "))
                    .unwrap_or_else(|| {
                        meta["authors"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(serde_json::Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" & ")
                    });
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
            Some(CoverAction::FromEbook) => {
                let extracted = lib
                    .as_ref()
                    .and_then(|l| l.books.iter().find(|b| b.id == id))
                    .and_then(|book| {
                        let mut fmts: Vec<_> = book.formats.iter().collect();
                        fmts.sort_by_key(|f| {
                            input_order
                                .iter()
                                .position(|p| p.eq_ignore_ascii_case(&f.name))
                                .unwrap_or(usize::MAX)
                        });
                        for fmt in fmts {
                            if let Ok(path) = book.file(root, fmt)
                                && let Ok(mi) = bindery_formats::read_metadata(&path)
                                && let Some(bytes) = mi.cover
                            {
                                return Some(bytes);
                            }
                        }
                        None
                    });
                extracted.map(Some)
            }
            Some(CoverAction::Trim) => {
                let trimmed = lib
                    .as_ref()
                    .and_then(|l| l.books.iter().find(|b| b.id == id))
                    .and_then(|book| book.cover(root))
                    .map(|path| trim_cover_bytes(&std::fs::read(path)?))
                    .transpose();
                match trimmed {
                    Ok(bytes) => bytes.flatten().map(Some),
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

#[derive(Default)]
struct MergedMetadata {
    fields: BTreeMap<String, String>,
    series_indices: BTreeMap<String, String>,
    identifiers: BTreeMap<String, String>,
    tags: Vec<String>,
    lists: BTreeMap<String, Vec<String>>,
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

// Preserve the target's order and spelling, then append only new values.
fn append_distinct(list: &mut Vec<String>, value: &Value) {
    let mut seen: BTreeSet<_> = list.iter().map(|s| s.to_lowercase()).collect();
    for item in strings(value).map(str::trim) {
        if !item.is_empty() && seen.insert(item.to_lowercase()) {
            list.push(item.to_owned());
        }
    }
}

fn identifiers(meta: &Value) -> impl Iterator<Item = (String, String)> {
    meta["identifiers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let value = value.as_str()?.trim();
            (!value.is_empty()).then(|| (key.to_lowercase(), value.to_owned()))
        })
}

impl MergedMetadata {
    fn new(target: &Value, columns: &[crate::custom::Column]) -> Self {
        let mut merged = Self {
            tags: strings(&target["tags"]).map(str::to_owned).collect(),
            identifiers: identifiers(target).collect(),
            ..Self::default()
        };
        for col in columns.iter().filter(|c| c.multiple) {
            merged.lists.insert(
                col.key.clone(),
                strings(&target[&col.key]).map(str::to_owned).collect(),
            );
        }
        merged.fill_fields(target, columns);
        merged
    }

    fn add_source(&mut self, source: &Value, columns: &[crate::custom::Column]) {
        append_distinct(&mut self.tags, &source["tags"]);
        for (key, list) in &mut self.lists {
            append_distinct(list, &source[key]);
        }
        for (key, value) in identifiers(source) {
            self.identifiers.entry(key).or_insert(value);
        }
        self.fill_fields(source, columns);
    }

    fn append_comment(&mut self, key: &str, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let entry = self.fields.entry(key.to_owned()).or_default();
        if !entry.contains(text.trim()) {
            if !entry.is_empty() {
                entry.push_str("\n\n");
            }
            entry.push_str(&text);
        }
    }

    // Visit the target first. A series and its index come from the same book.
    fn fill_fields(&mut self, meta: &Value, columns: &[crate::custom::Column]) {
        self.append_comment("comments", read_field_text(meta, "comments"));
        for key in ["publisher", "languages", "pubdate", "series"] {
            if self.fields.contains_key(key) {
                continue;
            }
            let value = read_field_text(meta, key);
            if value.trim().is_empty() || (key == "pubdate" && crate::is_undefined_datetime(&value))
            {
                continue;
            }
            self.fields.insert(key.into(), value);
            if key == "series" {
                self.series_index(meta, key);
            }
        }
        if !self.fields.contains_key("rating")
            && let Some(rating) = meta["rating"].as_f64().filter(|&n| n > 0.0)
        {
            self.fields.insert("rating".into(), rating.to_string());
        }
        for col in columns.iter().filter(|c| !c.multiple) {
            let value = col.text(&meta[&col.key]);
            if col.kind == "comments" {
                self.append_comment(&col.key, value);
            } else if !value.trim().is_empty()
                && !(col.kind == "datetime" && crate::is_undefined_datetime(&value))
                && !self.fields.contains_key(&col.key)
            {
                self.fields.insert(col.key.clone(), value);
                if col.kind == "series" {
                    self.series_index(meta, &col.key);
                }
            }
        }
    }

    fn series_index(&mut self, meta: &Value, key: &str) {
        let value = read_field_text(meta, &format!("{key}_index"));
        if !value.trim().is_empty() {
            self.series_indices.insert(key.to_owned(), value);
        }
    }

    fn finish(
        mut self,
        target: &Value,
        columns: &[crate::custom::Column],
    ) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        if self.fields.contains_key("series") && !self.series_indices.contains_key("series") {
            self.series_index(target, "series");
        }
        if let Some(index) = self.series_indices.remove("series") {
            self.fields.insert("series_index".into(), index);
        }
        self.fields.insert("tags".into(), self.tags.join(", "));
        // A custom column can itself be named "#foo_index". Apply generated
        // index keys in the same column order as the other merged values.
        let mut custom = BTreeMap::new();
        for col in columns {
            if let Some(list) = self.lists.remove(&col.key) {
                if !list.is_empty() {
                    custom.insert(col.key.clone(), col.text(&Value::from(list)));
                }
            } else if let Some(value) = self.fields.remove(&col.key) {
                custom.insert(col.key.clone(), value);
                if let Some(index) = self.series_indices.remove(&col.key) {
                    custom.insert(format!("{}_index", col.key), index);
                }
            }
        }
        self.fields.append(&mut custom);
        (self.fields, self.identifiers)
    }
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
    let mut seen = std::collections::BTreeSet::new();
    let sources: Vec<i64> = source_ids
        .iter()
        .copied()
        .filter(|&id| id != target_id && seen.insert(id))
        .collect();
    if sources.is_empty() {
        return Err("Select at least two distinct books to merge.".into());
    }

    let lib = crate::library::Library::open(root)?;
    let target_book = lib
        .books
        .iter()
        .find(|b| b.id == target_id)
        .ok_or("Target book not found in library")?;
    let target_meta = metadata(root, target_id)?;
    let custom_cols: Vec<crate::custom::Column> = {
        let db = crate::connect_read(root)?;
        crate::custom::columns(&db)?
    }
    .into_iter()
    .filter(|c| c.editable)
    .collect();
    let mut merged = MergedMetadata::new(&target_meta, &custom_cols);
    let mut existing_formats: BTreeSet<String> = target_book
        .formats
        .iter()
        .map(|f| f.name.to_ascii_uppercase())
        .collect();
    let mut cover_bytes: Option<Vec<u8>> = None;
    let target_has_cover = target_book.cover(root).is_some();

    let mut formats_to_attach = Vec::new();
    let mut extras = Vec::new();
    let mut report = MergeReport::default();

    for &src_id in &sources {
        let src_book = lib
            .books
            .iter()
            .find(|b| b.id == src_id)
            .ok_or("Source book not found in library")?;
        let src_meta = metadata(root, src_id)?;
        report.merged_books += 1;

        merged.add_source(&src_meta, &custom_cols);
        if !target_has_cover
            && cover_bytes.is_none()
            && let Some(cpath) = src_book.cover(root)
        {
            cover_bytes = Some(std::fs::read(cpath)?);
        }
        let dir = crate::journal::path_inside(root, &src_book.directory)?;
        let mut managed = Vec::with_capacity(src_book.formats.len());
        for fmt in &src_book.formats {
            let path = src_book.file(root, fmt)?;
            if existing_formats.insert(fmt.name.to_ascii_uppercase()) {
                formats_to_attach.push(path.clone());
            } else if delete_others
                && let Some(kept) = target_book
                    .formats
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(&fmt.name))
            {
                // A missing target format must not send its only usable copy to trash.
                target_book.file(root, kept)?;
            }
            managed.push(path);
        }
        extras.push((dir, managed));
    }

    let (fields, ids_map) = merged.finish(&target_meta, &custom_cols);
    let cover_opt = cover_bytes.as_deref().map(Some);
    // Commit the full target before any source can be trashed. Staging once also
    // avoids a temporary spool and one rewrite per attached format.
    crate::metadata::edit_validated(
        root,
        target_id,
        &fields,
        cover_opt,
        |_, _| Ok(()),
        |db, next| {
            crate::metadata::replace_identifiers(db, target_id, &ids_map)?;
            crate::metadata::insert_formats(
                db,
                target_id,
                next,
                formats_to_attach.iter().map(|p| p.as_path()),
            )?;
            for (dir, managed) in extras {
                if dir.try_exists()? {
                    copy_extras(&dir, next, &managed, true)?;
                }
            }
            for &src_id in &sources {
                crate::annotations::copy_into(db, src_id, db, target_id)?;
            }
            Ok(())
        },
    )?;
    report.added_formats = formats_to_attach.len();

    if delete_others {
        for &src_id in &sources {
            crate::remove(root, src_id)?;
            report.removed_books += 1;
        }
    }

    Ok(report)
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
            report
                .errors
                .push(format!("Book #{id} is no longer in the library."));
            continue;
        };
        for fmt in &book.formats {
            let src = match book.file(root, fmt) {
                Ok(src) => src,
                Err(e) => {
                    report
                        .errors
                        .push(format!("Book #{id} ({}): {e}", fmt.name));
                    continue;
                }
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

    // Validate both databases before starting a batch. Read only the selected
    // books below, without evaluating every composite field in both libraries.
    for root in [&src_canon, &dst_canon] {
        crate::journal::recover(root)?;
        drop(crate::connect_read(root)?);
    }
    let mut report = CopyReport::default();
    for &id in ids {
        let lock = match copy_book(&src_canon, &dst_canon, id, delete_after) {
            Ok(lock) => lock,
            Err(e) => {
                report.errors.push(format!("Book #{id}: {e}"));
                continue;
            }
        };
        report.copied_books += 1;
        if delete_after {
            match crate::metadata::remove_locked(&src_canon, id, lock) {
                Ok(()) => report.deleted_books += 1,
                Err(e) => report
                    .errors
                    .push(format!("Book #{id} copied, source removal failed: {e}")),
            }
        }
    }
    Ok(report)
}

// Keep the source locked until a move has also committed its trash entry.
fn copy_book(
    src_root: &Path,
    dst_root: &Path,
    id: i64,
    preserve_uuid: bool,
) -> Result<crate::journal::LibraryLock> {
    use crate::journal::LibraryLock;
    // Opposite-direction copies must acquire both library locks in the same order.
    let source_first = (src_root < dst_root)
        .then(|| LibraryLock::take(src_root))
        .transpose()?;
    crate::journal::write_book(dst_root, |db, next| {
        let lock = match source_first {
            Some(lock) => lock,
            None => LibraryLock::take(src_root)?,
        };
        let mut source = crate::connect_read(src_root)?;
        let source = source.transaction()?;
        let meta = crate::read_metadata(&source, id)?;
        let directory = Path::new(meta["path"].as_str().ok_or("Missing book path")?);
        let title = meta["title"].as_str().ok_or("Missing book title")?;
        let mut formats = Vec::new();
        let mut stmt = source.prepare("SELECT format,name FROM data WHERE book=?")?;
        for row in stmt.query_map([id], |row| {
            Ok(crate::library::Format {
                name: row.get(0)?,
                stem: row.get(1)?,
            })
        })? {
            formats.push(crate::library::format_file(
                src_root, directory, title, &row?,
            )?);
        }
        let dir = crate::journal::path_inside(src_root, directory)?;
        if dst_root.starts_with(&dir) {
            return Err("Destination library is inside the source book folder".into());
        }
        let import = copy_metadata(&dir, title, &meta)?;
        let authors = new_author_sorts(&source, db, id)?;
        let (new_id, dest) = crate::metadata::insert_book(
            db,
            next,
            &import.title,
            &import,
            formats.iter().map(|p| p.as_path()),
        )?;
        if preserve_uuid && let Some(uuid) = meta["uuid"].as_str().filter(|s| !s.is_empty()) {
            db.execute(
                "UPDATE books SET uuid=? WHERE id=?",
                rusqlite::params![uuid, new_id],
            )?;
        }
        if let Some(ts) = meta["timestamp"]
            .as_str()
            .filter(|ts| !crate::is_undefined_datetime(ts))
        {
            db.execute(
                "UPDATE books SET timestamp=? WHERE id=?",
                rusqlite::params![ts, new_id],
            )?;
        }
        let identifiers = serde_json::from_value(meta["identifiers"].clone())?;
        crate::metadata::replace_identifiers(db, new_id, &identifiers)?;
        for (name, sort) in authors {
            db.execute(
                "UPDATE authors SET sort=? WHERE name=?",
                rusqlite::params![sort, name],
            )?;
        }
        let src_columns = crate::custom::columns(&source)?;
        let mut dst_columns = crate::custom::columns(db)?;
        // Apply the same compatibility rules to values and their category URLs.
        dst_columns.retain(|col| {
            col.editable
                && src_columns
                    .iter()
                    .any(|sc| sc.key == col.key && sc.kind == col.kind)
        });
        for col in &dst_columns {
            col.restore(
                db,
                new_id,
                &meta[&col.key],
                &meta[format!("{}_index", col.key)],
            )?;
        }
        let maps = crate::links::read(&source, id, &src_columns)?;
        crate::links::fill_missing(db, &dst_columns, &maps)?;
        if dir.try_exists()? {
            copy_extras(&dir, next, &formats, true)?;
        }
        crate::annotations::copy_into(&source, id, db, new_id)?;
        copy_book_settings(&source, id, db, new_id)?;
        crate::opf::save(db, new_id, next)?;
        Ok((lock, None, dest))
    })
}

fn copy_metadata(dir: &Path, title: &str, meta: &serde_json::Value) -> Result<crate::Import> {
    let mut fields = BTreeMap::new();
    for key in [
        "publisher",
        "series",
        "series_index",
        "comments",
        "title_sort",
        "author_sort",
        "tags",
        "languages",
        "pubdate",
    ] {
        let v = read_field_text(meta, key);
        if key == "pubdate" && crate::is_undefined_datetime(&v) {
            fields.insert(key.into(), crate::UNDEFINED_DATE.into());
        } else if !v.trim().is_empty() {
            fields.insert(key.into(), v);
        }
    }
    if let Some(r) = meta["rating"].as_f64().filter(|&v| v > 0.0) {
        fields.insert("rating".into(), r.to_string());
    }
    let cover_path = crate::journal::path_inside(dir, Path::new("cover.jpg"))?;
    let cover = match std::fs::read(cover_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && meta["has_cover"] != true => None,
        Err(e) => return Err(format!("Cannot copy cover.jpg for {title}: {e}").into()),
    };
    Ok(crate::Import {
        title: title.to_owned(),
        authors: serde_json::from_value(meta["authors"].clone())?,
        fields,
        cover,
    })
}

// calibre includes arbitrary supplementary files, even outside data/. Never
// share writable hard links across libraries or overwrite a renamed format.
fn copy_extras(
    dir: &Path,
    next: &Path,
    managed: &[std::path::PathBuf],
    book_root: bool,
) -> Result<()> {
    use std::fs;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if managed
            .iter()
            .any(|m| m == &path || same_file::is_same_file(m, &path).unwrap_or(false))
        {
            continue;
        }
        let name = entry.file_name();
        let ty = entry.file_type()?;
        if ty.is_file()
            && (crate::config::file_manager_metadata(&name)
                || (book_root
                    && (name.eq_ignore_ascii_case("cover.jpg")
                        || name.eq_ignore_ascii_case("metadata.opf"))))
        {
            continue;
        }
        let dst = next.join(&name);
        if ty.is_dir() {
            fs::create_dir_all(&dst)?;
            copy_extras(&path, &dst, &[], false)?;
        } else if ty.is_file() {
            let mut target = dst;
            let mut n = 0;
            while target.try_exists()? {
                let conflict = if n == 0 {
                    "merge conflict".to_owned()
                } else {
                    format!("merge conflict {n}")
                };
                target = next.join(conflict).join(&name);
                n += 1;
            }
            fs::create_dir_all(target.parent().ok_or("Invalid supplement path")?)?;
            fs::copy(&path, target)?;
        } else {
            return Err(format!("Cannot safely copy {}", path.display()).into());
        }
    }
    Ok(())
}

fn new_author_sorts(
    source: &rusqlite::Connection,
    db: &rusqlite::Connection,
    id: i64,
) -> Result<Vec<(String, String)>> {
    let mut stmt = source.prepare("SELECT a.name, a.sort FROM authors a JOIN books_authors_link l ON a.id=l.author WHERE l.book=? AND a.sort<>''")?;
    let mut exists = db.prepare("SELECT EXISTS(SELECT 1 FROM authors WHERE name=?)")?;
    let mut sorts = Vec::new();
    for row in stmt.query_map([id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (name, sort) = row?;
        if !exists.query_row([&name], |r| r.get::<_, bool>(0))? {
            sorts.push((name, sort));
        }
    }
    Ok(sorts)
}

fn copy_book_settings(
    source: &rusqlite::Connection,
    id: i64,
    db: &rusqlite::Connection,
    new_id: i64,
) -> Result<()> {
    use rusqlite::{OptionalExtension, params};
    let pages = source.query_row(
        "SELECT pages, algorithm, format, format_size, needs_scan FROM books_pages_link WHERE book=?",
        [id],
        |row| Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, bool>(4)?,
        )),
    ).optional()?;
    if let Some((count, algorithm, format, size, scan)) = pages {
        db.execute(
            "UPDATE books_pages_link SET pages=?, algorithm=?, format=?, format_size=?, needs_scan=? WHERE book=?",
            params![count, algorithm, format, size, scan, new_id],
        )?;
    }
    // Keep calibre's serialized conversion settings opaque.
    let mut options = source.prepare("SELECT format,data FROM conversion_options WHERE book=?")?;
    for row in options.query_map([id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, rusqlite::types::Value>(1)?,
        ))
    })? {
        let (format, data) = row?;
        db.execute(
            "INSERT INTO conversion_options(book,format,data) VALUES(?,?,?)",
            params![new_id, format, data],
        )?;
    }
    Ok(())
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
    if let Some(rep) = replacement
        && old.to_lowercase() == rep.to_lowercase()
        && old != rep
    {
        let (table, link_table, fk) = match field {
            "authors" => ("authors", "books_authors_link", "author"),
            "tags" => ("tags", "books_tags_link", "tag"),
            "series" => ("series", "books_series_link", "series"),
            "publisher" => ("publishers", "books_publishers_link", "publisher"),
            _ => unreachable!(),
        };
        let db_old = if field == "authors" {
            old.replace(',', "|")
        } else {
            old.to_owned()
        };
        let db_new = if field == "authors" {
            rep.replace(',', "|")
        } else {
            rep.to_owned()
        };
        let affected_ids: Vec<i64> = {
            crate::journal::recover(root)?;
            let _lock = crate::journal::LibraryLock::take(root)?;
            let mut db = crate::connect(root)?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let matched_ids: Vec<i64> = tx
                .prepare(&format!(
                    "SELECT id FROM {table} WHERE name = ?1 COLLATE NOCASE OR rune_lower(name) = rune_lower(?1)"
                ))?
                .query_map([&db_old], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if matched_ids.is_empty() {
                return Ok(0);
            }
            let mut book_ids = std::collections::BTreeSet::new();
            for cat_id in &matched_ids {
                let mut q =
                    tx.prepare(&format!("SELECT book FROM {link_table} WHERE {fk} = ?1"))?;
                for b in q.query_map([cat_id], |r| r.get::<_, i64>(0))? {
                    book_ids.insert(b?);
                }
            }
            let primary_id = matched_ids[0];
            for &extra_id in matched_ids.iter().skip(1) {
                if matches!(field, "series" | "publisher") {
                    tx.execute(
                        &format!("UPDATE {link_table} SET {fk} = ?1 WHERE {fk} = ?2"),
                        rusqlite::params![primary_id, extra_id],
                    )?;
                } else {
                    tx.execute(
                        &format!(
                            "INSERT OR IGNORE INTO {link_table}(book, {fk}) SELECT book, ?1 FROM {link_table} WHERE {fk} = ?2"
                        ),
                        rusqlite::params![primary_id, extra_id],
                    )?;
                    tx.execute(
                        &format!("DELETE FROM {link_table} WHERE {fk} = ?1"),
                        [extra_id],
                    )?;
                }
                tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [extra_id])?;
            }
            if field == "authors" {
                tx.execute(
                    "UPDATE authors SET name = ?1, sort = CASE WHEN sort IS NULL OR rune_lower(sort) = rune_lower(author_to_author_sort(name)) THEN author_to_author_sort(?1) ELSE sort END WHERE id = ?2",
                    rusqlite::params![db_new, primary_id],
                )?;
            } else {
                tx.execute(
                    &format!("UPDATE {table} SET name = ?1 WHERE id = ?2"),
                    rusqlite::params![db_new, primary_id],
                )?;
            }
            for &book_id in &book_ids {
                if field == "authors" {
                    tx.execute(
                        "UPDATE books SET author_sort=(SELECT group_concat(author_sort, ' & ') FROM (
                            SELECT coalesce(a.sort,author_to_author_sort(a.name)) AS author_sort
                            FROM books_authors_link l JOIN authors a ON a.id=l.author WHERE l.book=?1 ORDER BY l.id
                         )) WHERE id=?1",
                        [book_id],
                    )?;
                }
                tx.execute(
                    "UPDATE books SET last_modified=strftime('%Y-%m-%d %H:%M:%f+00:00','now') WHERE id=?1",
                    [book_id],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO metadata_dirtied(book) VALUES(?1)",
                    [book_id],
                )?;
            }
            tx.commit()?;
            book_ids.into_iter().collect()
        };
        let lib = crate::library::Library::open(root)?;
        for book_id in &affected_ids {
            let mut fields = BTreeMap::<String, String>::new();
            if field == "authors"
                && let Some(book) = lib.books.iter().find(|b| b.id == *book_id)
            {
                fields.insert(
                    "authors".into(),
                    bindery_formats::join_authors(&book.authors),
                );
            }
            edit(root, *book_id, &fields, None)?;
        }
        return Ok(affected_ids.len());
    }
    let lib = crate::library::Library::open(root)?;
    let old_lower = old.to_lowercase();
    let rep_lower = replacement.map(str::to_lowercase);
    let mut updated = 0usize;

    for book in &lib.books {
        let mut fields = BTreeMap::<String, String>::new();
        match field {
            "authors" => {
                if !book.authors.iter().any(|a| a.to_lowercase() == old_lower) {
                    continue;
                }
                let mut next = Vec::new();
                for a in &book.authors {
                    if a.to_lowercase() == old_lower {
                        if let (Some(rep), Some(rep_l)) = (replacement, rep_lower.as_deref())
                            && !next.iter().any(|e: &String| e.to_lowercase() == rep_l)
                        {
                            next.push(rep.to_owned());
                        }
                    } else {
                        let a_lower = a.to_lowercase();
                        if !next.iter().any(|e| e.to_lowercase() == a_lower) {
                            next.push(a.clone());
                        }
                    }
                }
                if next.is_empty() {
                    next.push("Unknown".into());
                }
                fields.insert("authors".into(), bindery_formats::join_authors(&next));
            }
            "tags" => {
                if !book.tags.iter().any(|t| t.to_lowercase() == old_lower) {
                    continue;
                }
                let mut next = Vec::new();
                for t in &book.tags {
                    if t.to_lowercase() == old_lower {
                        if let (Some(rep), Some(rep_l)) = (replacement, rep_lower.as_deref())
                            && !next.iter().any(|e: &String| e.to_lowercase() == rep_l)
                        {
                            next.push(rep.to_owned());
                        }
                    } else {
                        let t_lower = t.to_lowercase();
                        if !next.iter().any(|e| e.to_lowercase() == t_lower) {
                            next.push(t.clone());
                        }
                    }
                }
                fields.insert("tags".into(), next.join(", "));
            }
            "series" => {
                if !book
                    .series
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase() == old_lower)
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
                    .is_some_and(|p| p.to_lowercase() == old_lower);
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub reason: String,
    pub book_ids: Vec<i64>,
}

/// Scan the library for duplicate book records sharing an ISBN or normalized title + author.
pub fn find_duplicates(lib: &crate::library::Library) -> Vec<DuplicateGroup> {
    let mut by_isbn = BTreeMap::<String, Vec<i64>>::new();
    let mut by_title_author = BTreeMap::<String, (String, Vec<i64>)>::new();
    for book in &lib.books {
        if let Some(isbns) = book.extra.get("isbn") {
            for raw in isbns {
                if let Some(norm) = crate::metadata::isbn_duplicate_key(raw) {
                    by_isbn.entry(norm).or_default().push(book.id);
                }
            }
        }
        let norm_title: String = book
            .title
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !norm_title.is_empty() {
            let norm_author: String = book
                .authors
                .iter()
                .map(|a| {
                    a.to_lowercase()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
                .join(" & ");
            let key = format!("{norm_title}||{norm_author}");
            let label = if book.authors.is_empty() {
                book.title.clone()
            } else {
                format!("{} — {}", book.title, book.authors.join(" & "))
            };
            by_title_author
                .entry(key)
                .or_insert_with(|| (label, Vec::new()))
                .1
                .push(book.id);
        }
    }
    let mut groups = Vec::new();
    let mut seen_sets = std::collections::BTreeSet::<Vec<i64>>::new();
    for (isbn, mut ids) in by_isbn {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() >= 2 && seen_sets.insert(ids.clone()) {
            groups.push(DuplicateGroup {
                reason: format!("Same ISBN ({isbn})"),
                book_ids: ids,
            });
        }
    }
    for (_, (label, mut ids)) in by_title_author {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() >= 2 && seen_sets.insert(ids.clone()) {
            groups.push(DuplicateGroup {
                reason: format!("Same title & author: {label}"),
                book_ids: ids,
            });
        }
    }
    groups
}

/// Permanently remove all trashed books and formats under `<root>/.caltrash`.
pub fn empty_trash(root: &Path) -> Result<usize> {
    crate::journal::recover(root)?;
    let _lock = crate::journal::LibraryLock::take(root)?;
    let trash = crate::journal::path_inside(root, Path::new(".caltrash"))?;
    let mut removed = 0usize;
    for sub in ["b", "f"] {
        let dir = crate::journal::path_inside(&trash, Path::new(sub))?;
        if !dir.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            removed += 1;
        }
    }
    let db = crate::connect(root)?;
    let has_rune_trash: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='rune_trash')",
        [],
        |r| r.get(0),
    )?;
    if has_rune_trash {
        db.execute("DELETE FROM rune_trash", [])?;
    }
    Ok(removed)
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

    #[test]
    fn bulk_clear_sorts_series_step_and_destination_search_replace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The First Volume".into(),
                authors: vec!["Ada Lovelace".into()],
                fields: BTreeMap::from([
                    ("publisher".into(), "Old Press".into()),
                    ("series".into(), "Old Series".into()),
                    ("tags".into(), "SciFi".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "A Second Volume".into(),
                authors: vec!["Grace Hopper".into()],
                fields: BTreeMap::from([("publisher".into(), "Old Press".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        // Series start/step + clear publisher + auto title/author sort + S&R destination append
        let spec = BulkEdit {
            clear_publisher: true,
            series: Some("Saga".into()),
            auto_number_series: true,
            series_start: Some(10.0),
            series_step: Some(0.5),
            auto_title_sort: true,
            auto_author_sort: true,
            search_replace: Some(SearchReplace {
                field: "title".into(),
                destination: Some("tags".into()),
                mode: ReplaceMode::Append,
                search: r".*Volume".into(),
                replace: "VolumeTagged".into(),
                regex: true,
                case_sensitive: false,
            }),
            ..Default::default()
        };
        let rep = apply(&root, &[id1, id2], &spec).unwrap();
        assert_eq!(rep.updated, 2);
        assert!(rep.errors.is_empty());

        let m1 = metadata(&root, id1).unwrap();
        let m2 = metadata(&root, id2).unwrap();
        assert_eq!(m1["publisher"], "");
        assert_eq!(m1["series"], "Saga");
        assert_eq!(m1["series_index"], 10.0);
        assert_eq!(m2["series_index"], 10.5);
        assert_eq!(m1["title_sort"], "First Volume, The");
        assert_eq!(m1["author_sort"], "Lovelace, Ada");
        assert_eq!(m2["author_sort"], "Hopper, Grace");
        let tags1: Vec<&str> = m1["tags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert!(tags1.contains(&"SciFi"));
        assert!(tags1.contains(&"VolumeTagged"));

        // Clear series
        let rep2 = apply(
            &root,
            &[id1],
            &BulkEdit {
                clear_series: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep2.updated, 1);
        assert_eq!(metadata(&root, id1).unwrap()["series"], "");

        // Duplicate detection (same title & author)
        let dup_id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "The First Volume".into(),
                authors: vec!["Ada Lovelace".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let lib = crate::library::Library::open(&root).unwrap();
        let dups = find_duplicates(&lib);
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].book_ids, vec![id1, dup_id]);

        // Remove + empty trash
        crate::remove(&root, dup_id).unwrap();
        assert!(!crate::removed(&root).unwrap().is_empty());
        assert!(empty_trash(&root).unwrap() >= 1);
        assert!(crate::removed(&root).unwrap().is_empty());
    }

    #[test]
    fn bulk_trim_leaves_uniform_covers_and_metadata_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, "text").unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(12, 16)
            .write_to(&mut cover, image::ImageFormat::Jpeg)
            .unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Plain".into(),
                cover: Some(cover.into_inner()),
                ..Default::default()
            },
        )
        .unwrap();
        let before = metadata(&root, id).unwrap();
        let report = apply(
            &root,
            &[id],
            &BulkEdit {
                cover: Some(CoverAction::Trim),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.updated, 0);
        assert_eq!(metadata(&root, id).unwrap(), before);
    }

    #[test]
    fn trim_cover_bytes_handles_rgba_png_without_failing_jpeg_encode() {
        let mut rgba = image::RgbaImage::from_pixel(20, 20, image::Rgba([255, 255, 255, 255]));
        for y in 5..15 {
            for x in 4..16 {
                rgba.put_pixel(x, y, image::Rgba([20, 80, 180, 255]));
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        rgba.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let trimmed = trim_cover_bytes(&png.into_inner()).unwrap().unwrap();
        let decoded = image::load_from_memory(&trimmed).unwrap();
        assert_eq!(decoded.width(), 12);
        assert_eq!(decoded.height(), 10);
    }

    #[test]
    fn bulk_swap_and_search_replace_preserve_ampersands_and_custom_separators() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        crate::create(&root).unwrap();
        crate::custom::create(&root, "genre", "Genre", "text", true, serde_json::json!({}))
            .unwrap();
        crate::custom::create(
            &root,
            "editors",
            "Editors",
            "text",
            true,
            serde_json::json!({"is_names": true}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, "hello").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Original Title".into(),
                authors: vec!["Simon & Schuster".into(), "Alice Smith".into()],
                fields: BTreeMap::from([
                    ("#genre".into(), "Fantasy".into()),
                    ("#editors".into(), "Barnes && Noble & Ada Lovelace".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Search & Replace on authors preserves "Simon & Schuster" instead of splitting it.
        let sr_authors = SearchReplace {
            field: "authors".into(),
            destination: None,
            mode: ReplaceMode::Replace,
            search: "Alice Smith".into(),
            replace: "Bob Jones".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_authors, 10).unwrap();
        assert_eq!(preview[0].1, "Simon && Schuster & Alice Smith");
        assert_eq!(preview[0].2, "Simon && Schuster & Bob Jones");
        let rep = apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_authors),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rep.updated, 1);
        assert!(rep.errors.is_empty());
        assert_eq!(
            metadata(&root, id).unwrap()["authors"],
            serde_json::json!(["Simon & Schuster", "Bob Jones"])
        );

        // 2. Prepend/Append on multi-value custom column (#genre) inserts ", ".
        let sr_genre_append = SearchReplace {
            field: "title".into(),
            destination: Some("#genre".into()),
            mode: ReplaceMode::Append,
            search: "Original Title".into(),
            replace: "Classic".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_genre_append, 10).unwrap();
        assert_eq!(preview[0].1, "Fantasy");
        assert_eq!(preview[0].2, "Fantasy, Classic");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_genre_append),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#genre"],
            serde_json::json!(["Fantasy", "Classic"])
        );

        let sr_genre_prepend = SearchReplace {
            field: "title".into(),
            destination: Some("#genre".into()),
            mode: ReplaceMode::Prepend,
            search: "Original Title".into(),
            replace: "Award".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_genre_prepend, 10).unwrap();
        assert_eq!(preview[0].2, "Award, Fantasy, Classic");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_genre_prepend),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#genre"],
            serde_json::json!(["Award", "Fantasy", "Classic"])
        );

        // 3. is_names custom column (#editors) joins with " & ", escapes "&", and appends with " & ".
        let sr_editors = SearchReplace {
            field: "title".into(),
            destination: Some("#editors".into()),
            mode: ReplaceMode::Append,
            search: "Original Title".into(),
            replace: "Grace Hopper".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_editors, 10).unwrap();
        assert_eq!(preview[0].1, "Barnes && Noble & Ada Lovelace");
        assert_eq!(
            preview[0].2,
            "Barnes && Noble & Ada Lovelace & Grace Hopper"
        );
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_editors),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["#editors"],
            serde_json::json!(["Barnes & Noble", "Ada Lovelace", "Grace Hopper"])
        );

        // 4. swap_title_author turns authors with "&" into a clean title without doubled "&&".
        let id_swap = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Jane Austen".into(),
                authors: vec!["Simon & Schuster".into()],
                ..Default::default()
            },
        )
        .unwrap();
        apply(
            &root,
            &[id_swap],
            &BulkEdit {
                swap_title_author: true,
                ..Default::default()
            },
        )
        .unwrap();
        let swapped = metadata(&root, id_swap).unwrap();
        assert_eq!(swapped["title"], "Simon & Schuster");
        assert_eq!(swapped["authors"], serde_json::json!(["Jane Austen"]));
    }

    #[test]
    fn unicode_case_folding_in_bulk_tags_merge_and_next_series_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("a.txt");
        std::fs::write(&src, b"body").unwrap();

        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 1".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([
                    ("series".into(), "Épopée".into()),
                    ("series_index".into(), "2".into()),
                    ("tags".into(), "Été, Sci-Fi".into()),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Book 2".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("tags".into(), "été, Fantasy".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let lib = crate::library::Library::open(&root).unwrap();
        assert_eq!(lib.next_series_index("épopée"), 3.0);

        // Bulk add/remove tags matches Unicode case-insensitively.
        apply(
            &root,
            &[id1],
            &BulkEdit {
                add_tags: vec!["été".into()],
                remove_tags: vec!["ÉTÉ".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id1).unwrap()["tags"],
            serde_json::json!(["Sci-Fi", "été"])
        );

        // Merge attachments once, even if the selection contains duplicate IDs.
        {
            let data = crate::data_files::BookData::open(&root, id2).unwrap();
            for i in 0..5 {
                data.add(&format!("f{i}.txt"), std::io::Cursor::new(b"hello"), false)
                    .unwrap();
            }
        }
        let report = merge_books(&root, id1, &[id1, id2, id2], false).unwrap();
        assert_eq!(report.merged_books, 1);
        assert_eq!(report.removed_books, 0);
        assert_eq!(
            metadata(&root, id1).unwrap()["tags"],
            serde_json::json!(["Sci-Fi", "été", "Fantasy"])
        );
        let merged_data = crate::data_files::BookData::open(&root, id1)
            .unwrap()
            .list()
            .unwrap();
        assert_eq!(merged_data.len(), 5);
    }

    #[cfg(unix)]
    #[test]
    fn empty_trash_rejects_symlinked_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let sentinel = outside.join("keep.txt");
        std::fs::write(&sentinel, b"do not delete").unwrap();

        let caltrash = root.join(".caltrash");
        std::fs::create_dir_all(&caltrash).unwrap();
        std::os::unix::fs::symlink(&outside, caltrash.join("b")).unwrap();

        assert!(empty_trash(&root).is_err());
        assert!(sentinel.is_file());
    }

    #[test]
    fn merge_books_ignores_undefined_custom_datetime_and_linked_fk_update_aborts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();

        crate::custom::create(
            &root,
            "read_date",
            "Read date",
            "datetime",
            false,
            serde_json::json!({}),
        )
        .unwrap();
        let shelf_id = crate::custom::create(
            &root,
            "shelf",
            "Shelf",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let target_src = dir.path().join("Target.txt");
        let source_src = dir.path().join("Source.txt");
        std::fs::write(&target_src, b"target").unwrap();
        std::fs::write(&source_src, b"source").unwrap();
        let (target, _) = crate::import_file(&root, &target_src).unwrap();
        let (source, _) = crate::import_file(&root, &source_src).unwrap();

        // Target has Calibre's undefined date sentinel; source has a valid date.
        let target_fields = BTreeMap::from([
            ("#read_date".to_owned(), "0101-01-01".to_owned()),
            ("#shelf".to_owned(), "Favorites".to_owned()),
        ]);
        crate::edit(&root, target, &target_fields, None).unwrap();
        let source_fields = BTreeMap::from([("#read_date".to_owned(), "2024-05-01".to_owned())]);
        crate::edit(&root, source, &source_fields, None).unwrap();

        merge_books(&root, target, &[source], true).unwrap();
        let merged = metadata(&root, target).unwrap();
        assert_eq!(
            crate::display_date(merged["#read_date"].as_str().unwrap_or_default()),
            "2024-05-01",
            "undefined custom datetime sentinel on target must not block real date from source"
        );

        // Linked custom column UPDATE trigger must enforce FK on `value`, not a nonexistent `author` column.
        let db = rusqlite::Connection::open(root.join("metadata.db")).unwrap();
        let link_table = format!("books_custom_column_{shelf_id}_link");
        let err = db
            .execute(
                &format!("UPDATE {link_table} SET value = 999999 WHERE book = ?1"),
                [target],
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("Foreign key violation"),
            "expected FK violation from update trigger, got: {err}"
        );
    }

    #[test]
    fn bulk_search_replace_append_and_prepend_identifiers_with_separator() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Identifiers".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("identifiers".into(), "isbn:9780140449136".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let sr_append = SearchReplace {
            field: "title".into(),
            destination: Some("identifiers".into()),
            mode: ReplaceMode::Append,
            search: "Identifiers".into(),
            replace: "doi:10.1234/abc".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_append, 10).unwrap();
        assert_eq!(preview[0].1, "isbn:9780140449136");
        assert_eq!(preview[0].2, "isbn:9780140449136, doi:10.1234/abc");
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_append),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["identifiers"],
            serde_json::json!({
                "isbn": "9780140449136",
                "doi": "10.1234/abc"
            })
        );

        let sr_prepend = SearchReplace {
            field: "title".into(),
            destination: Some("identifiers".into()),
            mode: ReplaceMode::Prepend,
            search: "Identifiers".into(),
            replace: "asin:B001234567".into(),
            regex: false,
            case_sensitive: true,
        };
        let preview = preview_search_replace(&root, &[id], &sr_prepend, 10).unwrap();
        assert_eq!(
            preview[0].2,
            "asin:B001234567, doi:10.1234/abc, isbn:9780140449136"
        );
        apply(
            &root,
            &[id],
            &BulkEdit {
                search_replace: Some(sr_prepend),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            metadata(&root, id).unwrap()["identifiers"],
            serde_json::json!({
                "asin": "B001234567",
                "doi": "10.1234/abc",
                "isbn": "9780140449136"
            })
        );
    }

    #[test]
    fn merge_books_skips_os_file_manager_metadata_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        crate::create(&root).unwrap();
        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let id1 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Target".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = crate::add(
            &root,
            &src,
            &crate::Import {
                title: "Source".into(),
                authors: vec!["Author".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let dir1 = root.join(metadata(&root, id1).unwrap()["path"].as_str().unwrap());
        let dir2 = root.join(metadata(&root, id2).unwrap()["path"].as_str().unwrap());
        for d in [&dir1, &dir2] {
            for meta_file in [".DS_Store", "._sidecar", "Thumbs.db", "desktop.ini"] {
                std::fs::write(d.join(meta_file), b"junk").unwrap();
            }
        }
        std::fs::create_dir_all(dir2.join("data")).unwrap();
        std::fs::write(dir2.join("data/notes.txt"), b"keep").unwrap();
        std::fs::write(dir2.join("data/.DS_Store"), b"junk").unwrap();

        merge_books(&root, id1, &[id2], false).unwrap();
        assert!(!dir1.join("merge conflict").exists());
        assert_eq!(std::fs::read(dir1.join("data/notes.txt")).unwrap(), b"keep");
        assert!(!dir1.join("data/.DS_Store").exists());
        let report = crate::check::library(&root).unwrap();
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn copy_extras_skips_mixed_case_root_sidecars_and_keeps_nested_data_files() {
        let dir = tempfile::tempdir().unwrap();
        let src_lib = dir.path().join("SrcLib");
        let dst_lib = dir.path().join("DstLib");
        crate::create(&src_lib).unwrap();
        crate::create(&dst_lib).unwrap();
        crate::custom::create(
            &src_lib,
            "tags2",
            "Tags2",
            "text",
            true,
            serde_json::json!({}),
        )
        .unwrap();
        crate::custom::create(
            &dst_lib,
            "tags2",
            "Tags2",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let src = dir.path().join("book.txt");
        std::fs::write(&src, b"body").unwrap();
        let mut cover = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut cover, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = cover.into_inner();

        let target_id = crate::add(
            &src_lib,
            &src,
            &crate::Import {
                title: "Target".into(),
                authors: vec!["Author".into()],
                cover: Some(jpeg.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let source_id = crate::add(
            &src_lib,
            &src,
            &crate::Import {
                title: "Source".into(),
                authors: vec!["Author".into()],
                fields: BTreeMap::from([("#tags2".into(), "One, Two".into())]),
                ..Default::default()
            },
        )
        .unwrap();

        let target_rel = metadata(&src_lib, target_id).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_owned();
        let target_dir = src_lib.join(&target_rel);
        let source_dir = src_lib.join(
            metadata(&src_lib, source_id).unwrap()["path"]
                .as_str()
                .unwrap(),
        );
        std::fs::rename(
            source_dir.join("metadata.opf"),
            source_dir.join("Metadata.opf"),
        )
        .unwrap();
        std::fs::rename(
            source_dir.join("Source - Author.txt"),
            source_dir.join("Source - Author.TXT"),
        )
        .unwrap();
        std::fs::write(source_dir.join("COVER.JPG"), &jpeg).unwrap();
        std::fs::create_dir_all(source_dir.join("data")).unwrap();
        std::fs::write(source_dir.join("data/cover.jpg"), b"nested-cover").unwrap();
        std::fs::write(source_dir.join("data/metadata.opf"), b"nested-opf").unwrap();

        let copied = copy_to_library(&src_lib, &dst_lib, &[source_id], false).unwrap();
        assert_eq!(copied.copied_books, 1);
        assert!(copied.errors.is_empty(), "{:?}", copied.errors);
        let dst_opened = crate::library::Library::open(&dst_lib).unwrap();
        let dst_id = dst_opened.books[0].id;
        let dst_meta = metadata(&dst_lib, dst_id).unwrap();
        assert_eq!(dst_meta["#tags2"], "One, Two");
        let dst_dir = dst_lib.join(dst_meta["path"].as_str().unwrap());
        assert!(!dst_dir.join("merge conflict").exists());
        let dst_names: Vec<String> = std::fs::read_dir(&dst_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !dst_names
                .iter()
                .any(|n| n == "COVER.JPG" || n == "Metadata.opf" || n == "Source - Author.TXT"),
            "unexpected mixed-case sidecars or duplicate format in copied book: {dst_names:?}"
        );
        assert_eq!(
            std::fs::read(dst_dir.join("data/cover.jpg")).unwrap(),
            b"nested-cover"
        );
        assert_eq!(
            std::fs::read(dst_dir.join("data/metadata.opf")).unwrap(),
            b"nested-opf"
        );
        let report = crate::check::library(&dst_lib).unwrap();
        assert!(report.is_empty(), "{report:?}");

        merge_books(&src_lib, target_id, &[source_id], false).unwrap();
        assert!(!target_dir.join("merge conflict").exists());
        let target_names: Vec<String> = std::fs::read_dir(&target_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !target_names
                .iter()
                .any(|n| n == "COVER.JPG" || n == "Metadata.opf" || n == "Source - Author.TXT"),
            "unexpected mixed-case sidecars or duplicate format in merged target: {target_names:?}"
        );
        assert_eq!(
            std::fs::read(target_dir.join("data/cover.jpg")).unwrap(),
            b"nested-cover"
        );
        assert_eq!(
            std::fs::read(target_dir.join("data/metadata.opf")).unwrap(),
            b"nested-opf"
        );
        let src_report = crate::check::library(&src_lib).unwrap();
        let target_label = format!("Target ({target_id})");
        let target_issues: Vec<_> = src_report
            .iter()
            .flat_map(|(kind, rows)| {
                rows.iter()
                    .filter(|(label, path)| {
                        label == &target_label || Path::new(path).starts_with(&target_rel)
                    })
                    .map(move |row| (kind, row))
            })
            .collect();
        assert!(target_issues.is_empty(), "{target_issues:?}");
    }
}
