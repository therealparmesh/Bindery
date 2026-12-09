//! Draft metadata and staged covers. A lookup or a cover transform never commits a library edit.
use crate::{
    Book, Library, State, Update,
    actions::{self, Result},
    cover, dialog,
    theme::{self, Palette},
    ui::{
        BadgeTone, badge, button, card, danger_button, field_label, filled_button, headline,
        multiline_field, muted, section, segmented_control, status_banner, text_field,
        tonal_button, top_bar,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, el, row};
use rune_kit::{
    Card, Collapsible, DateField, DateFieldState, Divider, Field, NumberField, NumberFieldState,
    ScrollBar, Select, SelectAppearance,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const FIELDS: [(&str, &str); 13] = [
    ("title", "Title"),
    ("authors", "Authors"),
    ("series", "Series"),
    ("series_index", "Series number"),
    ("tags", "Tags"),
    ("publisher", "Publisher"),
    ("identifiers", "Identifiers"),
    ("languages", "Languages"),
    ("rating", "Rating"),
    ("comments", "Description"),
    ("pubdate", "Publication date"),
    ("title_sort", "Title sort"),
    ("author_sort", "Author sort"),
];

fn field_placeholder(key: &str) -> &'static str {
    match key {
        "authors" => "Separate with &",
        "tags" => "Comma-separated",
        "identifiers" => "isbn:…, amazon:…, google:…",
        "languages" => "Comma-separated, e.g. eng, fra",
        _ => "",
    }
}

fn numeric_eq(a: &str, b: &str) -> bool {
    let (ta, tb) = (a.trim(), b.trim());
    if ta == tb {
        return true;
    }
    if let (Ok(fa), Ok(fb)) = (ta.parse::<f64>(), tb.parse::<f64>()) {
        fa.is_finite() && fb.is_finite() && (fa - fb).abs() < 1e-9
    } else {
        false
    }
}
const COMMON_LANGUAGES: [&str; 12] = [
    "eng", "fra", "deu", "spa", "ita", "jpn", "zho", "por", "rus", "nld", "kor", "ara",
];
type Values = BTreeMap<String, String>;

#[derive(Clone, Default)]
pub(crate) struct CompletionCatalog {
    authors: Vec<String>,
    series: Vec<String>,
    tags: Vec<(String, usize)>,
    publishers: Vec<String>,
    languages: Vec<String>,
    custom: BTreeMap<String, Vec<String>>,
    custom_multiple: BTreeMap<String, bool>,
    custom_is_names: BTreeMap<String, bool>,
}

impl CompletionCatalog {
    fn from_library(lib: &Library, cats: &bindery_catalogue::library::Categories) -> Self {
        let mut languages: Vec<String> = cats.languages.iter().map(|(v, _)| v.clone()).collect();
        for code in COMMON_LANGUAGES {
            if !languages.iter().any(|l| l.eq_ignore_ascii_case(code)) {
                languages.push(code.to_owned());
            }
        }
        let custom = cats
            .custom
            .iter()
            .map(|(k, vals)| (k.clone(), vals.iter().map(|(v, _)| v.clone()).collect()))
            .collect();
        let custom_multiple = lib
            .custom_columns
            .iter()
            .map(|c| (c.key.clone(), c.multiple))
            .collect();
        let custom_is_names = lib
            .custom_columns
            .iter()
            .map(|c| (c.key.clone(), c.separator == " & "))
            .collect();
        Self {
            authors: cats.authors.iter().map(|(v, _)| v.clone()).collect(),
            series: cats.series.iter().map(|(v, _)| v.clone()).collect(),
            tags: cats.tags.clone(),
            publishers: cats.publishers.iter().map(|(v, _)| v.clone()).collect(),
            languages,
            custom,
            custom_multiple,
            custom_is_names,
        }
    }

    fn values_for(&self, key: &str) -> Vec<String> {
        match key {
            "authors" => self.authors.clone(),
            "series" => self.series.clone(),
            "tags" => self.tags.iter().map(|(t, _)| t.clone()).collect(),
            "publisher" => self.publishers.clone(),
            "languages" => self.languages.clone(),
            k if k.starts_with('#') => self.custom.get(k).cloned().unwrap_or_default(),
            _ => Vec::new(),
        }
    }
}

pub(crate) struct CustomField {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) enum_values: Vec<String>,
    pub(crate) original: String,
    pub(crate) draft: TextEdit,
    pub(crate) date: Option<DateFieldState>,
    pub(crate) number: Option<NumberFieldState>,
    number_synced: String,
    pub(crate) select_open: bool,
}

impl CustomField {
    fn new(
        key: String,
        name: String,
        kind: String,
        enum_values: Vec<String>,
        original: String,
    ) -> Self {
        let draft = TextEdit::new(&original);
        let date =
            (kind == "datetime").then(|| DateFieldState::new(theme::parse_date_value(&original)));
        let number = matches!(kind.as_str(), "int" | "float")
            .then(|| NumberFieldState::new(original.trim().parse::<f64>().ok()));
        let number_synced = number
            .as_ref()
            .map(|nf| nf.text().to_owned())
            .unwrap_or_default();
        Self {
            key,
            name,
            kind,
            enum_values,
            original,
            draft,
            date,
            number,
            number_synced,
            select_open: false,
        }
    }

    fn sync_typed_state(&mut self) {
        if let Some(df) = self.date.as_mut() {
            df.set_value(theme::parse_date_value(&self.draft.text));
        }
        if let Some(nf) = self.number.as_mut() {
            nf.set_value(self.draft.text.trim().parse::<f64>().ok());
            self.number_synced = nf.text().to_owned();
        }
    }

    pub(crate) fn live_text(&self) -> &str {
        if let Some(nf) = &self.number
            && nf.text() != self.number_synced
        {
            return nf.text();
        }
        self.draft.text.as_str()
    }

    pub(crate) fn is_dirty(&self) -> bool {
        let current = self.live_text();
        if matches!(self.kind.as_str(), "int" | "float") {
            !numeric_eq(&self.original, current)
        } else {
            self.original != current
        }
    }
}

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new() -> Self {
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!("bindery-meta-{}-{nanos}-{seq}", std::process::id());
        Self(std::env::temp_dir().join(name))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) struct Editor {
    pub(crate) book_id: i64,
    original: Values,
    editions: Option<(LookupQuery, Vec<bindery_providers::BookMetadata>)>,
    pub(crate) custom: Vec<CustomField>,
    fields: Vec<TextEdit>,
    series_index_field: NumberFieldState,
    series_index_synced: String,
    pubdate_field: DateFieldState,
    catalog: CompletionCatalog,
    focused_field: Option<String>,
    pick_combos: BTreeMap<String, rune_kit::ComboboxState>,
    tag_manager_open: bool,
    book_formats: Vec<(String, PathBuf)>,
    selected_format: usize,
    cover_dims: Option<(u32, u32)>,
    cover_path: Option<PathBuf>,
    kindle_editions: Vec<(String, PathBuf)>,
    original_cover: Option<PathBuf>,
    preview: Option<rune::Image>,
    crop_box: TextEdit,
    scratch: Option<ScratchDir>,
    generation: usize,
    last_lookup: Option<(LookupQuery, std::time::Instant, Downloaded)>,
    lookup_diff: Vec<(String, String, String, String)>,
    lookup_prev_cover: Option<Option<PathBuf>>,
    lookup_downloaded_cover: Option<PathBuf>,
    pub(crate) confirm_discard: bool,
    drop_hover_cover: bool,
}

impl Drop for Editor {
    fn drop(&mut self) {
        if let Some(dir) = self.scratch.take() {
            let _ = std::thread::Builder::new()
                .name("bindery-scratch-cleanup".into())
                .spawn(move || drop(dir));
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LookupQuery {
    title: String,
    authors: String,
    identifiers: String,
    source: Option<&'static str>,
}

#[derive(Clone, Default)]
pub(crate) struct Downloaded {
    choices: Vec<bindery_providers::BookMetadata>,
    preferences: bindery_providers::ApplyPreferences,
    values: Values,
    cover: Option<PathBuf>,
    notices: Vec<String>,
    kindle_editions: Vec<(String, PathBuf)>,
    from_edition_choice: bool,
}

fn details(book: &Book) -> Values {
    let first = |k: &str| {
        book.extra
            .get(k)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_default()
    };
    let index = book
        .extra
        .get("series_index")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(1.0);
    let rating = book
        .extra
        .get("rating")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut ids = book.extra.get("identifiers").cloned().unwrap_or_default();
    ids.sort_by(|a, b| {
        let ka = a.split_once(':').map_or(a.as_str(), |(k, _)| k);
        let kb = b.split_once(':').map_or(b.as_str(), |(k, _)| k);
        ka.to_lowercase().cmp(&kb.to_lowercase())
    });
    let languages = book
        .extra
        .get("languages")
        .map(|v| v.join(", "))
        .unwrap_or_default();
    let pubdate = book
        .extra
        .get("pubdate")
        .and_then(|v| v.first())
        .map(|s| bindery_catalogue::display_date(s))
        .unwrap_or_default();
    let values = [
        book.title.clone(),
        book.authors
            .iter()
            .map(|author| author.replace('&', "&&"))
            .collect::<Vec<_>>()
            .join(" & "),
        book.series.clone().unwrap_or_default(),
        index.to_string(),
        book.tags.join(", "),
        first("publisher"),
        ids.join(", "),
        languages,
        rating.to_string(),
        first("comments"),
        pubdate,
        first("title_sort"),
        first("author_sort"),
    ];
    FIELDS
        .iter()
        .zip(values)
        .map(|((key, _), v)| (key.to_string(), v))
        .collect()
}

fn split_authors_raw(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                current.push('&');
            } else {
                parts.push(current.trim().to_owned());
                current.clear();
            }
        } else {
            current.push(c);
        }
    }
    parts.push(current.trim().to_owned());
    parts
}

fn active_token_with_sep(
    key: &str,
    text: &str,
    multi_comma: bool,
    is_names: bool,
) -> (Vec<String>, String) {
    if key == "authors" || (multi_comma && is_names) {
        let mut parts = split_authors_raw(text);
        let tail = parts.pop().unwrap_or_default();
        let existing: Vec<String> = parts.into_iter().filter(|s| !s.is_empty()).collect();
        (existing, tail)
    } else if key == "tags" || key == "languages" || multi_comma {
        let mut parts: Vec<String> = text.split(',').map(|s| s.trim().to_owned()).collect();
        let tail = parts.pop().unwrap_or_default();
        let existing: Vec<String> = parts.into_iter().filter(|s| !s.is_empty()).collect();
        (existing, tail)
    } else {
        (Vec::new(), text.trim().to_owned())
    }
}

fn active_token(key: &str, text: &str, multi_comma: bool) -> (Vec<String>, String) {
    active_token_with_sep(key, text, multi_comma, false)
}

pub(crate) fn rank_completions(
    candidates: &[String],
    existing: &[String],
    query: &str,
    limit: usize,
) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for item in candidates {
        if existing.iter().any(|e| e.eq_ignore_ascii_case(item)) {
            continue;
        }
        let lower = item.to_lowercase();
        if q.is_empty() {
            prefix.push(item.clone());
        } else if lower == q {
            continue;
        } else if lower.starts_with(&q) {
            prefix.push(item.clone());
        } else if lower.contains(&q) {
            contains.push(item.clone());
        }
    }
    prefix.extend(contains);
    prefix.truncate(limit);
    prefix
}

pub(crate) fn completion_suggestions(
    key: &str,
    current: &str,
    candidates: &[String],
    multi_comma: bool,
    picker_open: bool,
    limit: usize,
) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let multi = matches!(key, "authors" | "tags" | "languages") || multi_comma;
    if !multi
        && picker_open
        && candidates
            .iter()
            .any(|c| c.eq_ignore_ascii_case(current.trim()))
    {
        return rank_completions(candidates, &[current.trim().to_owned()], "", limit);
    }
    let (existing, tail) = active_token(key, current, multi_comma);
    rank_completions(candidates, &existing, &tail, limit)
}

pub(crate) fn apply_completion_value(
    key: &str,
    current: &str,
    chosen: &str,
    multi_comma: bool,
) -> String {
    apply_completion_value_with_sep(key, current, chosen, multi_comma, false)
}

pub(crate) fn apply_completion_value_with_sep(
    key: &str,
    current: &str,
    chosen: &str,
    multi_comma: bool,
    is_names: bool,
) -> String {
    if key == "authors" || (multi_comma && is_names) {
        let (mut existing, _) = active_token_with_sep(key, current, multi_comma, is_names);
        if !existing.iter().any(|e| e.eq_ignore_ascii_case(chosen)) {
            existing.push(chosen.to_owned());
        }
        existing
            .into_iter()
            .map(|a| a.replace('&', "&&"))
            .collect::<Vec<_>>()
            .join(" & ")
    } else if key == "tags" || key == "languages" || multi_comma {
        let (mut existing, _) = active_token(key, current, multi_comma);
        if !existing.iter().any(|e| e.eq_ignore_ascii_case(chosen)) {
            existing.push(chosen.to_owned());
        }
        existing.join(", ")
    } else {
        chosen.to_owned()
    }
}

impl Editor {
    pub(crate) fn value(&self, key: &str) -> &str {
        self.field_text(key)
    }

    pub(crate) fn set_field_text(&mut self, key: &str, value: String) {
        if let Some(i) = FIELDS.iter().position(|(k, _)| *k == key) {
            if key == "pubdate" {
                self.pubdate_field
                    .set_value(theme::parse_date_value(&value));
            } else if key == "series_index" {
                self.series_index_field
                    .set_value(value.trim().parse::<f64>().ok());
                self.series_index_synced = self.series_index_field.text().to_owned();
            }
            self.fields[i] = TextEdit::new(value);
        } else if let Some(entry) = self.custom.iter_mut().find(|c| c.key == key) {
            entry.draft = TextEdit::new(value);
            entry.sync_typed_state();
        }
    }

    fn series_index_live_text(&self) -> &str {
        if self.series_index_field.text() != self.series_index_synced {
            self.series_index_field.text()
        } else {
            self.fields[3].text.as_str()
        }
    }

    fn field_text(&self, key: &str) -> &str {
        if key == "series_index" {
            self.series_index_live_text()
        } else if let Some(i) = FIELDS.iter().position(|(k, _)| *k == key) {
            self.fields[i].text.as_str()
        } else {
            self.custom
                .iter()
                .find(|c| c.key == key)
                .map(CustomField::live_text)
                .unwrap_or_default()
        }
    }

    fn has_open_popover(&self) -> bool {
        self.pubdate_field.is_picker_open()
            || self
                .pick_combos
                .values()
                .any(rune_kit::ComboboxState::is_open)
            || self.custom.iter().any(|c| {
                c.select_open || c.date.as_ref().is_some_and(DateFieldState::is_picker_open)
            })
    }

    fn is_multi_custom(&self, key: &str) -> bool {
        self.catalog
            .custom_multiple
            .get(key)
            .copied()
            .unwrap_or(false)
    }

    fn is_names_custom(&self, key: &str) -> bool {
        self.catalog
            .custom_is_names
            .get(key)
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn suggestions_for(&self, key: &str, limit: usize) -> Vec<String> {
        let candidates = self.catalog.values_for(key);
        let multi = self.is_multi_custom(key);
        if multi && self.is_names_custom(key) {
            let (existing, tail) = active_token_with_sep(key, self.field_text(key), true, true);
            return rank_completions(&candidates, &existing, &tail, limit);
        }
        completion_suggestions(key, self.field_text(key), &candidates, multi, false, limit)
    }

    pub(crate) fn apply_suggestion(&mut self, key: &str, chosen: &str, next_series: Option<f64>) {
        let current = self.field_text(key).to_owned();
        let multi_custom = self.is_multi_custom(key);
        let is_names = self.is_names_custom(key);
        let next_value =
            apply_completion_value_with_sep(key, &current, chosen, multi_custom, is_names);
        self.set_field_text(key, next_value);
        if key == "series"
            && let Some(idx) = next_series
            && !self.original["series"].eq_ignore_ascii_case(chosen)
        {
            self.set_field_text("series_index", idx.to_string());
        }
        if key != "tags" && key != "authors" && key != "languages" && !multi_custom {
            if let Some(combo) = self.pick_combos.get_mut(key) {
                combo.close();
            }
            if self.focused_field.as_deref() == Some(key) {
                self.focused_field = None;
            }
        }
    }

    pub(crate) fn toggle_tag(&mut self, tag: &str) {
        let mut tags: Vec<String> = self
            .value("tags")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if let Some(pos) = tags.iter().position(|t| t.eq_ignore_ascii_case(tag)) {
            tags.remove(pos);
        } else {
            tags.push(tag.to_owned());
        }
        self.set_field_text("tags", tags.join(", "));
    }

    pub(crate) fn has_tag(&self, tag: &str) -> bool {
        self.value("tags")
            .split(',')
            .map(str::trim)
            .any(|t| t.eq_ignore_ascii_case(tag))
    }

    pub(crate) fn swap_title_author(&mut self) {
        let title = self.value("title").to_owned();
        let authors = self.value("authors").to_owned();
        if !authors.trim().is_empty() {
            let unescaped_authors = split_authors_raw(&authors)
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" & ");
            self.set_field_text("title", unescaped_authors);
            self.set_field_text("authors", title.replace('&', "&&"));
        }
    }

    pub(crate) fn compute_title_sort(&mut self) {
        let lang = self
            .value("languages")
            .split(',')
            .map(str::trim)
            .find(|s| !s.is_empty())
            .map(str::to_owned);
        let sort = bindery_catalogue::title_sort_for_language(self.value("title"), lang.as_deref());
        self.set_field_text("title_sort", sort);
    }

    fn new(
        lib: &Library,
        cats: &bindery_catalogue::library::Categories,
        book: &Book,
        preview: Option<rune::Image>,
        reused_catalog: Option<CompletionCatalog>,
    ) -> Self {
        let root = &lib.root;
        let original = details(book);
        let fields: Vec<TextEdit> = FIELDS
            .iter()
            .map(|(k, _)| TextEdit::new(&original[*k]))
            .collect();
        let original_cover = book.cover(root);
        let cover_dims = original_cover
            .as_deref()
            .and_then(|path| cover::dimensions(path).ok());
        let crop_box = cover_dims
            .map(|(w, h)| format!("0, 0, {w}, {h}"))
            .unwrap_or_default();
        let book_formats: Vec<(String, PathBuf)> = book
            .formats
            .iter()
            .filter_map(|f| Some((f.name.clone(), book.file(root, f).ok()?)))
            .collect();
        let mut custom = Vec::new();
        for c in lib.custom_columns.iter().filter(|c| c.editable) {
            let value = match book.extra.get(&c.key) {
                Some(vals) if c.multiple => vals
                    .iter()
                    .map(|v| {
                        if c.separator == " & " {
                            v.replace('&', "&&")
                        } else {
                            v.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&c.separator),
                Some(vals) => {
                    let raw = vals.first().map(String::as_str).unwrap_or_default();
                    if c.kind == "bool" {
                        match raw {
                            "1" | "true" => "true".to_owned(),
                            "0" | "false" => "false".to_owned(),
                            other => other.to_owned(),
                        }
                    } else if c.kind == "datetime" {
                        bindery_catalogue::display_date(raw)
                    } else {
                        raw.to_owned()
                    }
                }
                None => String::new(),
            };
            custom.push(CustomField::new(
                c.key.clone(),
                c.name.clone(),
                c.kind.clone(),
                c.enum_values.clone(),
                value,
            ));
            if c.kind == "series" {
                let idx_key = format!("{}_index", c.key);
                let idx_val = book
                    .extra
                    .get(&idx_key)
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_default();
                custom.push(CustomField::new(
                    idx_key,
                    format!("{} number", c.name),
                    "float".to_owned(),
                    Vec::new(),
                    idx_val,
                ));
            }
        }
        let series_index_field = NumberFieldState::new(
            fields
                .get(3)
                .and_then(|f| f.text.trim().parse::<f64>().ok()),
        );
        let series_index_synced = series_index_field.text().to_owned();
        let pubdate_field = DateFieldState::new(
            fields
                .get(10)
                .and_then(|f| theme::parse_date_value(&f.text)),
        );
        Self {
            book_id: book.id,
            custom,
            fields,
            series_index_field,
            series_index_synced,
            pubdate_field,
            catalog: reused_catalog.unwrap_or_else(|| CompletionCatalog::from_library(lib, cats)),
            focused_field: None,
            pick_combos: BTreeMap::new(),
            tag_manager_open: false,
            book_formats,
            selected_format: 0,
            cover_dims,
            original,
            editions: None,
            cover_path: original_cover.clone(),
            original_cover,
            kindle_editions: Vec::new(),
            preview,
            crop_box: TextEdit::new(crop_box),
            generation: 0,
            last_lookup: None,
            lookup_diff: Vec::new(),
            lookup_prev_cover: None,
            lookup_downloaded_cover: None,
            confirm_discard: false,
            drop_hover_cover: false,
            scratch: None,
        }
    }

    pub(crate) fn sync_loaded_preview(&mut self, book_id: i64, cover: &Option<rune::Image>) {
        if self.book_id == book_id
            && self.cover_path == self.original_cover
            && self.preview.is_none()
        {
            self.preview = cover.clone();
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        if FIELDS.iter().zip(&self.fields).any(|((k, _), f)| {
            let orig = self.original.get(*k).map(String::as_str).unwrap_or("");
            if *k == "series_index" {
                !numeric_eq(orig, self.series_index_live_text())
            } else {
                orig != f.text
            }
        }) {
            return true;
        }
        if self.custom.iter().any(CustomField::is_dirty) {
            return true;
        }
        self.cover_path != self.original_cover
    }

    fn revert_draft(&mut self, images: Option<&rune::ImageCache>) {
        self.fields = FIELDS
            .iter()
            .map(|(k, _)| TextEdit::new(self.original.get(*k).map(String::as_str).unwrap_or("")))
            .collect();
        self.series_index_field.set_value(
            self.fields
                .get(3)
                .and_then(|f| f.text.trim().parse::<f64>().ok()),
        );
        self.series_index_synced = self.series_index_field.text().to_owned();
        self.pubdate_field.close_picker();
        self.pubdate_field.set_value(
            self.fields
                .get(10)
                .and_then(|f| theme::parse_date_value(&f.text)),
        );
        for c in &mut self.custom {
            c.draft = TextEdit::new(c.original.as_str());
            c.select_open = false;
            if let Some(df) = c.date.as_mut() {
                df.close_picker();
            }
            c.sync_typed_state();
        }
        self.cover_path = self.original_cover.clone();
        self.preview = self.cover_path.as_deref().and_then(|p| {
            let bytes = std::fs::read(p).ok()?;
            images.map(|cache| cache.load_scaled(bytes, 160., 2.))
        });
        self.cover_dims = self
            .cover_path
            .as_deref()
            .and_then(|p| cover::dimensions(p).ok());
        self.editions = None;
        self.kindle_editions.clear();
        self.lookup_diff.clear();
        self.lookup_prev_cover = None;
        self.lookup_downloaded_cover = None;
        self.confirm_discard = false;
        let crop_box = self
            .cover_dims
            .map(|(w, h)| format!("0, 0, {w}, {h}"))
            .unwrap_or_default();
        self.crop_box = TextEdit::new(crop_box);
    }

    fn scratch_dir(&mut self) -> &Path {
        self.scratch.get_or_insert_with(ScratchDir::new).path()
    }

    fn output(&mut self) -> PathBuf {
        self.generation += 1;
        let gen_id = self.generation;
        self.scratch_dir().join(format!("cover-{gen_id}.jpg"))
    }

    pub(crate) fn changes(&self) -> Result<Vec<OsString>> {
        if self.value("title").trim().is_empty() {
            return Err("Enter a book title.".into());
        }
        let mut changes = Vec::new();
        for ((key, _), field) in FIELDS.iter().zip(&self.fields) {
            if *key == "series_index" {
                let raw = self.series_index_live_text();
                if numeric_eq(&self.original[*key], raw) {
                    continue;
                }
                let trimmed = raw.trim();
                if !trimmed.parse::<f64>().is_ok_and(f64::is_finite) {
                    return Err("Enter a numeric series number.".into());
                }
                changes.push(OsString::from(format!("{key}:{trimmed}")));
                continue;
            }
            if self.original[*key] == field.text {
                continue;
            }
            match *key {
                "rating"
                    if !field
                        .text
                        .parse::<f64>()
                        .is_ok_and(|v| (0.0..=5.0).contains(&v)) =>
                {
                    return Err("Enter a rating between 0 and 5.".into());
                }
                "identifiers" if bindery_formats::split_identifier_pairs(&field.text).is_err() => {
                    return Err("Enter identifiers as key:value pairs.".into());
                }
                _ => {}
            }
            changes.push(OsString::from(format!("{key}:{}", field.text)));
        }
        for c in &self.custom {
            if c.is_dirty() {
                let raw = c.live_text();
                let trimmed = raw.trim();
                match c.kind.as_str() {
                    "int" if !trimmed.is_empty() && trimmed.parse::<i64>().is_err() => {
                        return Err(format!("{} must be a whole number.", c.name));
                    }
                    "float"
                        if c.key.ends_with("_index")
                            && !trimmed.parse::<f64>().is_ok_and(f64::is_finite) =>
                    {
                        return Err(format!("{} must be a number.", c.name));
                    }
                    "float"
                        if !trimmed.is_empty()
                            && !trimmed.parse::<f64>().is_ok_and(f64::is_finite) =>
                    {
                        return Err(format!("{} must be a number.", c.name));
                    }
                    _ => {}
                }
                let out = if matches!(c.kind.as_str(), "int" | "float") {
                    trimmed
                } else {
                    raw
                };
                changes.push(OsString::from(format!("{}:{out}", c.key)));
            }
        }
        if self.cover_path != self.original_cover {
            let mut arg = OsString::from("cover:");
            if let Some(ref path) = self.cover_path {
                arg.push(path)
            }
            changes.push(arg);
        }
        Ok(changes)
    }
}

fn provider_query(query: &LookupQuery) -> bindery_providers::Lookup {
    let identifiers = bindery_formats::split_identifier_pairs(&query.identifiers)
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k.to_lowercase(), v))
        .collect();
    bindery_providers::Lookup {
        title: query.title.clone(),
        authors: query.authors.clone(),
        identifiers,
        sources: query.source.into_iter().map(str::to_owned).collect(),
    }
}

fn comment_html(value: &str) -> String {
    if value.trim_start().starts_with('<') {
        return value.to_string();
    }
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .split("\n\n")
        .map(|p| format!("<p class=\"description\">{}</p>", p.replace('\n', "<br />")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn lookup(query: &LookupQuery, dir: PathBuf) -> Result<Downloaded> {
    let providers = bindery_providers::Providers::new()?;
    let mut editions = providers.desktop_editions(&provider_query(query))?;
    if editions.len() > 1 {
        return Ok(Downloaded {
            choices: editions,
            ..Downloaded::default()
        });
    }
    let Some(book) = editions.pop() else {
        return Err("No results found".into());
    };
    let mut result = stage_download(book, &dir)?;
    result.preferences = providers.desktop_apply_preferences();
    Ok(result)
}

fn stage_download(result: bindery_providers::BookMetadata, dir: &Path) -> Result<Downloaded> {
    let stage_image = |data: &[u8], path: PathBuf| -> Result<PathBuf> {
        let decoded =
            image::load_from_memory(data).map_err(|e| format!("Invalid retailer cover: {e}"))?;
        decoded.to_rgb8().save(&path).map_err(|e| e.to_string())?;
        Ok(path)
    };
    let cover = result
        .cover
        .as_deref()
        .map(|data| stage_image(data, dir.join("download.jpg")))
        .transpose()?;
    let mut kindle_editions = Vec::new();
    for edition in result.kindle_editions {
        let path = stage_image(
            &edition.image,
            dir.join(format!("kindle-{}.jpg", edition.asin)),
        )?;
        let label = format!(
            "{} · {} × {}",
            edition.asin, edition.dimensions.0, edition.dimensions.1
        );
        kindle_editions.push((label, path));
    }
    Ok(Downloaded {
        values: result.values,
        kindle_editions,
        notices: result.notices,
        cover,
        ..Default::default()
    })
}

impl State {
    pub(crate) fn edit(&mut self) {
        self.edit_with_catalog(None);
    }

    fn edit_with_catalog(&mut self, catalog: Option<CompletionCatalog>) {
        if let (Some(lib), Some(book)) = (self.library.as_ref(), self.book()) {
            self.editor = Some(Editor::new(
                lib,
                self.all_categories(),
                book,
                self.cover.clone(),
                catalog,
            ));
            self.focused_inputs.clear();
            self.clear_message();
        }
    }

    pub(crate) fn adjacent_book_id(&self, book_id: i64, delta: isize) -> Option<i64> {
        let lib = self.library.as_ref()?;
        let pos = self
            .matches
            .iter()
            .position(|&i| lib.books[i].id == book_id)?;
        let next = pos.checked_add_signed(delta)?;
        let &idx = self.matches.get(next)?;
        Some(lib.books[idx].id)
    }

    pub(crate) fn step_edit(&mut self, delta: isize) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let current_id = editor.book_id;
        let changes = match editor.changes() {
            Ok(v) => v,
            Err(e) => {
                self.set_error(e);
                return;
            }
        };
        let Some(target_id) = self.adjacent_book_id(current_id, delta) else {
            return;
        };
        if changes.is_empty() {
            let catalog = self
                .editor
                .take()
                .map(|mut e| std::mem::take(&mut e.catalog));
            self.select(Some(target_id));
            self.edit_with_catalog(catalog);
            return;
        }
        let Some(root) = self.root() else { return };
        self.pending_edit_book = Some(target_id);
        self.saving_editor = true;
        let label = if delta < 0 {
            "Saving metadata and opening previous book…"
        } else {
            "Saving metadata and opening next book…"
        };
        self.run(label, move || {
            actions::set_fields(&root, current_id, &changes)?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                "Metadata saved.".into(),
                theme::StatusLevel::Success,
            ))
        });
    }

    pub(crate) fn pick_metadata_suggestion(&mut self, key: &str, value: &str) {
        let next_series = if key == "series" {
            self.library
                .as_ref()
                .map(|lib| lib.next_series_index(value))
        } else {
            None
        };
        if let Some(editor) = self.editor.as_mut() {
            editor.apply_suggestion(key, value, next_series);
        }
    }

    fn save_metadata(&mut self) {
        let (Some(root), Some(editor)) = (self.root(), self.editor.as_ref()) else {
            return;
        };
        let id = editor.book_id;
        let changes = match editor.changes() {
            Ok(v) => v,
            Err(e) => {
                self.set_error(e);
                return;
            }
        };
        if changes.is_empty() {
            self.editor = None;
            self.focused_inputs.clear();
            return;
        }
        self.pending_edit_book = None;
        self.saving_editor = true;
        self.run("Saving metadata and cover…", move || {
            actions::set_fields(&root, id, &changes)?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                "Metadata and cover saved.".into(),
                theme::StatusLevel::Success,
            ))
        });
    }

    pub(crate) fn paste_cover_from_clipboard(tx: &mut rune::Tx) {
        tx.read_clipboard(|s: &mut State, content, _| {
            let Some(img) = content.image() else {
                s.set_error("Clipboard does not contain an image.");
                return;
            };
            let Some((book_id, path)) = s.editor.as_mut().map(|e| {
                e.generation += 1;
                let gen_id = e.generation;
                (
                    e.book_id,
                    e.scratch_dir().join(format!("pasted-{gen_id}.png")),
                )
            }) else {
                return;
            };
            let png = img.png().to_vec();
            s.run("Pasting cover…", move || {
                ensure_parent_dir(&path)?;
                std::fs::write(&path, &png)
                    .map_err(|err| format!("Could not paste cover: {err}"))?;
                Ok(Update::CoverDraftReady(
                    book_id,
                    path,
                    "Pasted cover image from clipboard.".into(),
                ))
            });
        });
    }

    pub(crate) fn compute_author_sort(&mut self) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let book_id = ed.book_id;
        let authors: Vec<String> = split_authors_raw(ed.value("authors"))
            .into_iter()
            .filter(|a| !a.is_empty())
            .collect();
        let root = self.root();
        self.run("Computing author sort…", move || {
            let sort = root
                .as_deref()
                .and_then(|r| bindery_catalogue::sort_authors(r, &authors).ok())
                .unwrap_or_else(|| bindery_catalogue::default_author_sort(&authors));
            Ok(Update::AuthorSortComputed(book_id, sort))
        });
    }

    pub(crate) fn apply_author_sort(&mut self, book_id: i64, sort: String) {
        if let Some(e) = self.editor.as_mut()
            && e.book_id == book_id
        {
            e.set_field_text("author_sort", sort);
        }
        self.clear_message();
    }

    pub(crate) fn copy_cover_to_clipboard(&mut self) {
        let Some(path) = self.editor.as_ref().and_then(|e| e.cover_path.clone()) else {
            self.set_error("No cover image loaded to copy.");
            return;
        };
        self.run("Preparing cover for clipboard…", move || {
            let decoded = cover::load(&path)?.to_rgba8();
            let (w, h) = decoded.dimensions();
            let clip_img = rune::ClipboardImage::from_rgba(w, h, decoded.as_raw())
                .ok_or_else(|| "Could not encode cover image for clipboard.".to_string())?;
            Ok(Update::CoverClipboardReady(clip_img))
        });
    }

    fn set_cover_draft(&mut self, path: Option<PathBuf>) -> bool {
        let Some(e) = &mut self.editor else {
            return false;
        };
        if let Some(ref p) = path {
            match cover::dimensions(p) {
                Ok((w, h)) => {
                    e.cover_dims = Some((w, h));
                    e.crop_box = TextEdit::new(format!("0, 0, {w}, {h}"));
                }
                Err(err) => {
                    self.set_error(err);
                    return false;
                }
            }
        } else {
            e.cover_dims = None;
        }
        e.preview = path.as_ref().and_then(|p| {
            self.images
                .as_ref()
                .and_then(|cache| Some(cache.load_scaled(std::fs::read(p).ok()?, 300., 2.)))
        });
        e.cover_path = path;
        true
    }

    pub(crate) fn extract_from_format(&mut self, cover_only: bool) {
        let Some((book_id, fmt_name, path)) = self.editor.as_ref().and_then(|e| {
            let (fmt, path) = e.book_formats.get(e.selected_format)?.clone();
            Some((e.book_id, fmt, path))
        }) else {
            return;
        };
        if cover_only {
            let Some(to) = self.editor.as_mut().map(Editor::output) else {
                return;
            };
            self.run("Extracting cover from format…", move || {
                ensure_parent_dir(&to)?;
                let meta = bindery_formats::read_metadata(&path)
                    .map_err(|e| format!("Could not read metadata from {fmt_name}: {e}"))?;
                let bytes = meta
                    .cover
                    .ok_or_else(|| format!("No embedded cover found inside {fmt_name}."))?;
                image::load_from_memory(&bytes)
                    .map_err(|e| format!("Invalid embedded cover: {e}"))?
                    .to_rgb8()
                    .save(&to)
                    .map_err(|e| e.to_string())?;
                Ok(Update::CoverDraftReady(
                    book_id,
                    to,
                    format!("Extracted cover from {fmt_name}. Review and save."),
                ))
            });
            return;
        }
        self.run("Reading embedded metadata…", move || {
            let meta = bindery_formats::read_metadata(&path)
                .map_err(|e| format!("Could not read metadata from {fmt_name}: {e}"))?;
            Ok(Update::ExtractedMetadata(book_id, fmt_name, Box::new(meta)))
        });
    }

    pub(crate) fn apply_extracted_metadata(
        &mut self,
        book_id: i64,
        fmt_name: String,
        meta: bindery_formats::BookMetadata,
    ) {
        let Some(e) = self.editor.as_mut() else {
            return;
        };
        if e.book_id != book_id {
            return;
        }
        if !meta.title.trim().is_empty() {
            e.set_field_text("title", meta.title.trim().to_owned());
        }
        if !meta.authors.is_empty() {
            let joined = meta
                .authors
                .iter()
                .map(|a| a.replace('&', "&&"))
                .collect::<Vec<_>>()
                .join(" & ");
            e.set_field_text("authors", joined);
        }
        if let Some(s) = meta.title_sort.filter(|s| !s.trim().is_empty()) {
            e.set_field_text("title_sort", s);
        }
        if let Some(s) = meta.author_sort.filter(|s| !s.trim().is_empty()) {
            e.set_field_text("author_sort", s);
        }
        if let Some(p) = meta.publisher.filter(|s| !s.trim().is_empty()) {
            e.set_field_text("publisher", p);
        }
        if let Some(s) = meta.series.filter(|s| !s.trim().is_empty()) {
            e.set_field_text("series", s);
            if let Some(idx) = meta.series_index {
                e.set_field_text("series_index", idx.to_string());
            }
        }
        if !meta.tags.is_empty() {
            e.set_field_text("tags", meta.tags.join(", "));
        }
        if !meta.languages.is_empty() {
            e.set_field_text("languages", meta.languages.join(", "));
        }
        if let Some(r) = meta.rating {
            e.set_field_text("rating", (r / 2.0).to_string());
        }
        if let Some(pd) = meta.pubdate.filter(|s| !s.trim().is_empty())
            && let Ok(normalized) = bindery_catalogue::normalize_pubdate(&pd)
        {
            let display = bindery_catalogue::display_date(&normalized);
            if !display.is_empty() {
                e.set_field_text("pubdate", display);
            }
        }
        if let Some(c) = meta.comments.filter(|s| !s.trim().is_empty()) {
            e.set_field_text("comments", c);
        }
        if !meta.identifiers.is_empty() {
            let joined = meta
                .identifiers
                .into_iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>()
                .join(", ");
            e.set_field_text("identifiers", joined);
        }
        self.set_success(format!(
            "Loaded embedded metadata from {fmt_name}. Review and save."
        ));
    }

    pub(crate) fn apply_cover_draft(&mut self, book_id: i64, path: PathBuf, message: String) {
        if self.editor.as_ref().is_none_or(|e| e.book_id != book_id) {
            return;
        }
        self.clear_message();
        if self.set_cover_draft(Some(path)) && !message.is_empty() {
            self.set_success(message);
        }
    }

    fn change_cover(&mut self, operation: &str) {
        let Some(e) = &mut self.editor else { return };
        let book_id = e.book_id;
        let to = e.output();
        if operation == "generate" {
            let title = e.value("title").to_owned();
            let authors = e.value("authors").to_owned();
            self.run("Generating cover…", move || {
                ensure_parent_dir(&to)?;
                cover::generate(&title, &authors, &to)?;
                Ok(Update::CoverDraftReady(book_id, to, String::new()))
            });
            return;
        }
        let Some(from) = e.cover_path.clone() else {
            return;
        };
        match operation {
            "crop" => {
                let parsed = e
                    .crop_box
                    .text
                    .split(',')
                    .map(|v| v.trim().parse::<u32>())
                    .collect::<std::result::Result<Vec<_>, _>>();
                let [x, y, w, h] = match parsed.as_deref() {
                    Ok([x, y, w, h]) => [*x, *y, *w, *h],
                    _ => {
                        self.set_error("Enter x, y, width, and height in pixels.");
                        return;
                    }
                };
                self.run("Cropping cover…", move || {
                    ensure_parent_dir(&to)?;
                    cover::crop(&from, &to, x, y, w, h)?;
                    Ok(Update::CoverDraftReady(book_id, to, String::new()))
                });
            }
            "rotate-left" => self.run("Rotating cover…", move || {
                ensure_parent_dir(&to)?;
                cover::rotate(&from, &to, false)?;
                Ok(Update::CoverDraftReady(book_id, to, String::new()))
            }),
            "trim" => self.run("Trimming cover borders…", move || {
                ensure_parent_dir(&to)?;
                cover::trim(&from, &to)?;
                Ok(Update::CoverDraftReady(book_id, to, String::new()))
            }),
            _ => self.run("Rotating cover…", move || {
                ensure_parent_dir(&to)?;
                cover::rotate(&from, &to, true)?;
                Ok(Update::CoverDraftReady(book_id, to, String::new()))
            }),
        }
    }

    fn select_edition(&mut self, index: usize) {
        let Some(e) = &mut self.editor else { return };
        let Some((query, options)) = &e.editions else {
            return;
        };
        let Some(book) = options.get(index).cloned() else {
            return;
        };
        let book_id = e.book_id;
        let query = query.clone();
        let dir = e.output().with_extension("edition");
        self.run("Looking up the selected edition’s cover…", move || {
            std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
            let providers = bindery_providers::Providers::new()?;
            let book = providers.finish_edition(&provider_query(&query), book, true)?;
            let mut result = stage_download(book, &dir)?;
            result.preferences = providers.desktop_apply_preferences();
            result.from_edition_choice = true;
            Ok(Update::Lookup(book_id, query, result))
        });
    }

    fn download_metadata(&mut self, source: Option<&'static str>) {
        let Some(e) = &mut self.editor else { return };
        let book_id = e.book_id;
        let query = LookupQuery {
            title: e.value("title").to_owned(),
            authors: e.value("authors").to_owned(),
            identifiers: e.value("identifiers").to_owned(),
            source,
        };
        if let Some((previous, when, result)) = &e.last_lookup
            && previous == &query
            && when.elapsed().as_secs() < 120
        {
            let result = result.clone();
            self.apply_lookup(query, result);
            return;
        }
        let dir = e.output().with_extension("lookup");
        self.run("Looking up metadata and cover…", move || {
            std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
            let result = lookup(&query, dir)?;
            Ok(Update::Lookup(book_id, query, result))
        });
    }

    pub(crate) fn received_lookup(&mut self, book_id: i64, query: LookupQuery, result: Downloaded) {
        let Some(e) = &mut self.editor else { return };
        if e.book_id != book_id {
            return;
        }
        if !result.from_edition_choice {
            e.last_lookup = Some((query.clone(), std::time::Instant::now(), result.clone()));
        }
        self.apply_lookup(query, result);
    }

    fn apply_lookup(&mut self, query: LookupQuery, result: Downloaded) {
        let Some(e) = &mut self.editor else { return };
        if !result.choices.is_empty() {
            e.editions = Some((query, result.choices));
            self.set_info("Choose an edition to review its metadata and cover.");
            return;
        }
        e.editions = None;
        e.lookup_diff.clear();
        let prev_cover = e.cover_path.clone();
        for ((key, label), field) in FIELDS.iter().zip(&mut e.fields) {
            if result.preferences.ignored.contains(*key)
                || (*key == "series_index" && result.preferences.ignored.contains("series"))
            {
                continue;
            }
            if let Some(value) = result.values.get(*key) {
                let before = field.text.clone();
                if *key == "identifiers" {
                    let mut ids = BTreeMap::new();
                    for (k, v) in bindery_formats::split_identifier_pairs(&field.text)
                        .unwrap_or_default()
                        .into_iter()
                        .chain(bindery_formats::split_identifier_pairs(value).unwrap_or_default())
                    {
                        ids.insert(k.to_lowercase(), v);
                    }
                    *field = TextEdit::new(
                        ids.into_iter()
                            .map(|(k, v)| format!("{k}:{v}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                } else if *key == "tags" && !field.text.is_empty() {
                    let existing: Vec<_> = field
                        .text
                        .split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .collect();
                    let mut combined: Vec<_> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|t| {
                            !existing
                                .iter()
                                .any(|v| v.to_lowercase() == t.to_lowercase())
                        })
                        .collect();
                    combined.extend(existing);
                    *field = TextEdit::new(combined.join(", "));
                } else if *key == "comments"
                    && result.preferences.append_comments
                    && !field.text.is_empty()
                {
                    *field = TextEdit::new(format!(
                        "{}\n\n{}",
                        comment_html(&field.text),
                        comment_html(value)
                    ));
                } else if *key == "pubdate" {
                    if let Ok(normalized) = bindery_catalogue::normalize_pubdate(value) {
                        let display = bindery_catalogue::display_date(&normalized);
                        if !display.is_empty() {
                            *field = TextEdit::new(&display);
                        }
                    }
                } else {
                    *field = TextEdit::new(value);
                }
                if *key == "pubdate" {
                    e.pubdate_field
                        .set_value(theme::parse_date_value(&field.text));
                } else if *key == "series_index" {
                    e.series_index_field
                        .set_value(field.text.trim().parse::<f64>().ok());
                    e.series_index_synced = e.series_index_field.text().to_owned();
                }
                if field.text != before {
                    e.lookup_diff.push((
                        (*key).to_owned(),
                        (*label).to_owned(),
                        before,
                        field.text.clone(),
                    ));
                }
            }
        }
        e.kindle_editions = result.kindle_editions;
        if !result.preferences.ignored.contains("cover")
            && let Some(image) = result.cover
        {
            e.lookup_prev_cover = Some(prev_cover);
            e.lookup_downloaded_cover = Some(image.clone());
            self.set_cover_draft(Some(image));
        } else {
            e.lookup_prev_cover = None;
            e.lookup_downloaded_cover = None;
        }
        if result.notices.is_empty() {
            self.set_info("Review the downloaded metadata and cover, then save.");
        } else {
            self.set_info(format!(
                "Review the downloaded metadata. {}",
                result.notices.join(" ")
            ));
        }
    }
}

fn field_supports_picker(key: &str) -> bool {
    matches!(
        key,
        "authors" | "series" | "tags" | "publisher" | "languages"
    ) || key.starts_with('#')
}

fn suggestion_tray(editor: &Editor, key: &str, p: Palette, ready: bool) -> Option<El> {
    if editor.focused_field.as_deref() != Some(key) {
        return None;
    }
    let suggestions = editor.suggestions_for(key, 8);
    if suggestions.is_empty() {
        return None;
    }
    let mut chips = row().w_full().gap(5.).flex_wrap();
    for (idx, val) in suggestions.into_iter().enumerate() {
        let key_owned = key.to_owned();
        let val_owned = val.clone();
        chips = chips.child(
            rune_kit::Button::new(&val)
                .variant(rune_kit::ButtonVariant::Outline)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(!ready)
                .on_press(move |s: &mut State| s.pick_metadata_suggestion(&key_owned, &val_owned))
                .build(theme::kit_ref(p))
                .key(format!("pick-{key}-{idx}")),
        );
    }
    Some(
        col()
            .key(format!("suggest-{key}"))
            .w_full()
            .padding(8.)
            .gap(6.)
            .radius(10.)
            .fill(p.surface_container)
            .border(1., p.outline_variant)
            .child(muted(
                if key == "series" {
                    "Existing library values (choosing sets next number):"
                } else {
                    "Existing library values:"
                },
                p,
            ))
            .child(chips),
    )
}

fn value_picker_combobox(
    editor: &Editor,
    key: &str,
    label: &str,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> Option<El> {
    let values = editor.catalog.values_for(key);
    if values.is_empty() {
        return None;
    }
    let kit = theme::kit_ref(p);
    let options: Vec<rune_kit::ComboboxOption> = values
        .into_iter()
        .map(|v| rune_kit::ComboboxOption::new(v.clone(), v))
        .collect();
    let default_state = rune_kit::ComboboxState::default();
    let state = editor.pick_combos.get(key).unwrap_or(&default_state);
    let k_state = key.to_owned();
    let k_choose = key.to_owned();
    let current_val = editor.field_text(key).trim().to_owned();
    let trigger = rune_kit::Button::new("Pick…")
        .variant(rune_kit::ButtonVariant::Outline)
        .control_size(rune_kit::ControlSize::Regular)
        .disabled(!ready)
        .build(kit)
        .key(format!("toggle-pick-{key}"));
    Some(
        rune_kit::Combobox::new(
            format!("combo-pick-{key}"),
            state,
            &options,
            move |s: &mut State| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.pick_combos.entry(k_state.clone()).or_default()
                } else {
                    &mut s.scratch_combo
                }
            },
        )
        .label(format!("Pick existing {label}"))
        .current((!current_val.is_empty()).then_some(current_val.as_str()))
        .search_placeholder(format!("Filter {label}…"))
        .width(260.)
        .trigger(trigger)
        .disabled(!ready)
        .on_choose(move |s: &mut State, picked: &str, _| {
            s.pick_metadata_suggestion(&k_choose, picked);
        })
        .build(kit, overlays),
    )
}

fn labeled_field(editor: &Editor, i: usize, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let (key, label) = FIELDS[i];
    let key_focus = key.to_owned();
    let kit = theme::kit_ref(p);
    let input = if i == 9 {
        multiline_field(
            &editor.fields[i],
            format!("field-{i}"),
            label,
            p,
            ready,
            move |s: &mut State| {
                if let Some(ed) = s.editor.as_mut() {
                    &mut ed.fields[i]
                } else {
                    &mut s.scratch_edit
                }
            },
        )
    } else if key == "series_index" {
        NumberField::new(&editor.series_index_field)
            .label(label)
            .placeholder("1")
            .min(0.0)
            .step(1.0)
            .decimals(2)
            .allow_empty(false)
            .stepper(true)
            .width(None)
            .caret_color(p.primary)
            .disabled(!ready)
            .on_edit(|s: &mut State| {
                if let Some(ed) = s.editor.as_mut() {
                    &mut ed.series_index_field
                } else {
                    &mut s.scratch_number
                }
            })
            .on_change(|s: &mut State, val: Option<f64>| {
                if let Some(ed) = s.editor.as_mut() {
                    let txt = val
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| ed.series_index_field.text().to_owned());
                    ed.fields[3] = TextEdit::new(txt);
                    ed.series_index_synced = ed.series_index_field.text().to_owned();
                }
            })
            .build(kit)
            .key(format!("field-{i}"))
    } else if key == "pubdate" {
        let mut date_el = DateField::new(&editor.pubdate_field)
            .key(format!("field-{i}"))
            .label(label)
            .width(None)
            .disabled(!ready)
            .on_edit(|s: &mut State| {
                if let Some(ed) = s.editor.as_mut() {
                    &mut ed.pubdate_field
                } else {
                    &mut s.scratch_date
                }
            })
            .on_change(|s: &mut State, date: Option<rune_kit::DateValue>| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.fields[10] = TextEdit::new(date.map(|d| d.to_string()).unwrap_or_default());
                }
            });
        if let Some(today) = theme::local_today_date() {
            date_el = date_el.today(today);
        }
        date_el.build(kit, overlays)
    } else {
        text_field(
            &editor.fields[i],
            format!("field-{i}"),
            label,
            field_placeholder(key),
            p,
            ready,
            move |s: &mut State| {
                if let Some(ed) = s.editor.as_mut() {
                    &mut ed.fields[i]
                } else {
                    &mut s.scratch_edit
                }
            },
        )
    };

    let mut header = row()
        .w_full()
        .min_h(32.)
        .center_y()
        .gap(6.)
        .child(field_label(label, p).grow(1.));

    if field_supports_picker(key)
        && let Some(picker) = value_picker_combobox(editor, key, label, p, ready, overlays)
    {
        header = header.child(picker);
    }
    if key == "title_sort" {
        header = header.child(button(
            "compute-title-sort",
            "Auto-compute",
            p,
            ready,
            |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.compute_title_sort();
                }
            },
        ));
    }
    if key == "author_sort" {
        header = header.child(button(
            "compute-author-sort",
            "Auto-compute",
            p,
            ready,
            |s, _| s.compute_author_sort(),
        ));
    }
    if key == "comments"
        && editor.fields[9].text.contains('<')
        && editor.fields[9].text.contains('>')
    {
        header = header.child(button(
            "comments-strip-html",
            "Clean HTML",
            p,
            ready,
            |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    let cleaned = crate::ui::strip_html_description(&ed.fields[9].text);
                    ed.set_field_text("comments", cleaned);
                }
            },
        ));
    }
    if key == "pubdate" {
        header = header
            .child(button("pubdate-today", "Today", p, ready, |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.set_field_text("pubdate", bindery_catalogue::local_today());
                }
            }))
            .child(button("pubdate-clear", "Clear", p, ready, |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.pubdate_field.close_picker();
                    ed.set_field_text("pubdate", String::new());
                }
            }));
    }

    let mut box_col = col()
        .key(format!("field-wrap-{key}"))
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(header)
        .child(input);
    if field_supports_picker(key) {
        let k_enter = key_focus;
        box_col = box_col.on_focus_within_change(move |s: &mut State, within, _| {
            if let Some(ed) = s.editor.as_mut() {
                if within {
                    ed.focused_field = Some(k_enter.clone());
                } else if ed.focused_field.as_deref() == Some(k_enter.as_str()) {
                    ed.focused_field = None;
                }
            }
        });
    }

    if let Some(tray) = suggestion_tray(editor, key, p, ready) {
        box_col = box_col.child(tray);
    }
    if key == "tags" && !editor.catalog.tags.is_empty() {
        let kit = theme::kit_ref(p);
        let mut tag_chips = row().w_full().gap(5.).flex_wrap();
        for (idx, (tag, count)) in editor.catalog.tags.iter().enumerate() {
            let active = editor.has_tag(tag);
            let t = tag.clone();
            tag_chips = tag_chips.child(
                rune_kit::Checkbox::new(active)
                    .label(format!("{tag} ({count})"))
                    .disabled(!ready)
                    .on_toggle(move |s: &mut State| {
                        if let Some(ed) = s.editor.as_mut() {
                            ed.toggle_tag(&t);
                        }
                    })
                    .build(kit)
                    .key(format!("tag-mgr-{idx}")),
            );
        }
        let drawer = col()
            .key("tag-manager-drawer")
            .w_full()
            .padding(10.)
            .gap(6.)
            .radius(10.)
            .fill(p.surface_container)
            .border(1., p.outline_variant)
            .child(muted("Click tags to add or remove from this book:", p))
            .child(tag_chips);
        box_col = box_col.child(
            Collapsible::new("Manage tags", editor.tag_manager_open)
                .arrow_always()
                .disabled(!ready)
                .on_toggle(|s: &mut State| {
                    if let Some(ed) = s.editor.as_mut() {
                        ed.tag_manager_open = !ed.tag_manager_open;
                    }
                })
                .child(drawer)
                .build(kit)
                .key("toggle-tag-manager"),
        );
    }
    box_col
}

fn rating_picker(editor: &Editor, p: Palette, ready: bool) -> El {
    let current = editor.value("rating").trim().parse::<f64>().unwrap_or(0.0);
    let selected = if current <= 0.0 {
        0
    } else {
        (current.round() as usize).clamp(1, 5)
    };
    let stars = segmented_control(
        "rating-picker",
        "Book rating",
        &["None", "★", "★★", "★★★", "★★★★", "★★★★★"],
        selected,
        p,
        ready,
        |s, idx, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.set_field_text("rating", idx.to_string());
            }
        },
    );
    col()
        .key("field-wrap-rating")
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(field_label("Rating", p))
        .child(
            row()
                .w_full()
                .gap(8.)
                .center_y()
                .child(stars)
                .child(el().grow(1.))
                .child(
                    text_field(
                        &editor.fields[8],
                        "field-8",
                        "Rating",
                        "0–5",
                        p,
                        ready,
                        |s: &mut State| {
                            if let Some(ed) = s.editor.as_mut() {
                                &mut ed.fields[8]
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    )
                    .w(74.),
                ),
        )
}

fn lookup_diff_card(editor: &Editor, p: Palette, ready: bool) -> Option<El> {
    if editor.lookup_diff.is_empty() && editor.lookup_prev_cover.is_none() {
        return None;
    }
    let kit = theme::kit_ref(p);
    let mut diff_card = Card::new()
        .accent(p.primary)
        .title("Downloaded metadata changes", Some(&theme::INFO_ICON));
    for (i, (key, label, before, after)) in editor.lookup_diff.iter().enumerate() {
        let current = editor.value(key);
        let using_new = current == after;
        let k = key.clone();
        let b_val = before.clone();
        let a_val = after.clone();
        let short = |s: &str| {
            if s.is_empty() {
                "(empty)".to_owned()
            } else if s.chars().count() > 48 {
                let prefix: String = s.chars().take(48).collect();
                format!("{prefix}…")
            } else {
                s.to_owned()
            }
        };
        diff_card = diff_card.child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(theme::switch_control(
                    format!("lookup-diff-toggle-{i}"),
                    format!("Use downloaded {label}"),
                    using_new,
                    p,
                    ready,
                    move |s| {
                        if let Some(ed) = s.editor.as_mut() {
                            let target = if ed.value(&k) == a_val {
                                b_val.clone()
                            } else {
                                a_val.clone()
                            };
                            ed.set_field_text(&k, target);
                        }
                    },
                ))
                .child(
                    muted(format!("{} → {}", short(before), short(after)), p)
                        .truncate()
                        .grow(1.),
                ),
        );
    }
    if let (Some(prev), Some(downloaded)) =
        (&editor.lookup_prev_cover, &editor.lookup_downloaded_cover)
    {
        let prev_path = prev.clone();
        let dl_path = downloaded.clone();
        let using_downloaded = editor.cover_path.as_ref() == Some(downloaded);
        diff_card = diff_card.child(row().child(theme::switch_control(
            "lookup-diff-cover",
            "Use downloaded cover",
            using_downloaded,
            p,
            ready,
            move |s| {
                let currently_downloaded = s
                    .editor
                    .as_ref()
                    .is_some_and(|ed| ed.cover_path.as_ref() == Some(&dl_path));
                let target = if currently_downloaded {
                    prev_path.clone()
                } else {
                    Some(dl_path.clone())
                };
                let _ = s.set_cover_draft(target);
            },
        )));
    }
    Some(
        diff_card
            .action(button("lookup-diff-dismiss", "Done", p, ready, |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.lookup_diff.clear();
                    ed.lookup_prev_cover = None;
                    ed.lookup_downloaded_cover = None;
                }
            }))
            .build(kit)
            .fill(p.surface_container)
            .border(1., p.primary.alpha(0.35))
            .key("lookup-diff-box"),
    )
}

fn metadata_fields_card(editor: &Editor, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let mut fields = card(p)
        .w_full()
        .min_w(0.)
        .shrink_by(0.)
        .padding(20.)
        .gap(12.);
    if let Some(diff_box) = lookup_diff_card(editor, p, ready) {
        fields = fields.child(diff_box);
    }
    fields = fields
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(section("Bibliographic details", p).grow(1.))
                .child(button(
                    "swap-title-author",
                    "Swap title ↔ author",
                    p,
                    ready,
                    |s, _| {
                        if let Some(ed) = s.editor.as_mut() {
                            ed.swap_title_author();
                        }
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 0, p, ready, overlays).grow(3.))
                .child(labeled_field(editor, 11, p, ready, overlays).grow(2.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 1, p, ready, overlays).grow(3.))
                .child(labeled_field(editor, 12, p, ready, overlays).grow(2.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 2, p, ready, overlays).grow(3.))
                .child(labeled_field(editor, 3, p, ready, overlays).w(130.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 5, p, ready, overlays).grow(3.))
                .child(labeled_field(editor, 10, p, ready, overlays).grow(2.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 7, p, ready, overlays).grow(2.))
                .child(labeled_field(editor, 6, p, ready, overlays).grow(3.)),
        )
        .child(labeled_field(editor, 4, p, ready, overlays))
        .child(rating_picker(editor, p, ready))
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(labeled_field(editor, 9, p, ready, overlays));

    if !editor.custom.is_empty() {
        fields = fields
            .child(Divider::horizontal().build(kit).key("custom-cols-divider"))
            .child(section("Custom columns", p).key("custom-cols-heading"));
        for (i, cf) in editor.custom.iter().enumerate() {
            fields = fields.child(custom_field_row(editor, i, cf, p, ready, overlays));
        }
    }
    fields
}

fn custom_field_row(
    editor: &Editor,
    i: usize,
    cf: &CustomField,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    let key = &cf.key;
    let name = &cf.name;
    let field_key = format!("custom-{key}");
    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(field_label(name, p).grow(1.));
    let mut supports_suggestions = false;

    let input = match cf.kind.as_str() {
        "datetime" => {
            header = header
                .child(button(
                    &format!("custom-today-{key}"),
                    "Today",
                    p,
                    ready,
                    move |s, _| {
                        if let Some(ed) = s.editor.as_mut()
                            && let Some(row) = ed.custom.get_mut(i)
                        {
                            row.draft = TextEdit::new(bindery_catalogue::local_today());
                            row.sync_typed_state();
                        }
                    },
                ))
                .child(button(
                    &format!("custom-clear-{key}"),
                    "Clear",
                    p,
                    ready,
                    move |s, _| {
                        if let Some(ed) = s.editor.as_mut()
                            && let Some(row) = ed.custom.get_mut(i)
                        {
                            if let Some(df) = row.date.as_mut() {
                                df.close_picker();
                            }
                            row.draft = TextEdit::new("");
                            row.sync_typed_state();
                        }
                    },
                ));
            let empty_date = DateFieldState::empty();
            let date_state = cf.date.as_ref().unwrap_or(&empty_date);
            let mut date_el = DateField::new(date_state)
                .key(field_key)
                .label(name.clone())
                .width(None)
                .disabled(!ready)
                .on_edit(move |s: &mut State| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                        && let Some(df) = row.date.as_mut()
                    {
                        df
                    } else {
                        &mut s.scratch_date
                    }
                })
                .on_change(move |s: &mut State, date: Option<rune_kit::DateValue>| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        row.draft = TextEdit::new(date.map(|d| d.to_string()).unwrap_or_default());
                    }
                });
            if let Some(today) = theme::local_today_date() {
                date_el = date_el.today(today);
            }
            date_el.build(kit, overlays)
        }
        "bool" => {
            let sel = match cf.draft.text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => 1,
                "false" | "0" | "no" => 2,
                _ => 0,
            };
            row().child(segmented_control(
                field_key,
                name.clone(),
                &["Unset", "Yes", "No"],
                sel,
                p,
                ready,
                move |s, idx, _| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        let val = match idx {
                            1 => "true",
                            2 => "false",
                            _ => "",
                        };
                        row.draft = TextEdit::new(val);
                    }
                },
            ))
        }
        "enumeration" => {
            let none_label = if cf.enum_values.iter().any(|v| v == "None") {
                "(None)"
            } else {
                "None"
            };
            let mut options = Vec::with_capacity(cf.enum_values.len() + 2);
            options.push(none_label.to_owned());
            options.extend(cf.enum_values.iter().cloned());
            if !cf.draft.text.is_empty() && !cf.enum_values.iter().any(|v| v == &cf.draft.text) {
                options.push(cf.draft.text.clone());
            }
            let current = if cf.draft.text.is_empty() {
                none_label
            } else {
                cf.draft.text.as_str()
            };
            let options_for_choose = options.clone();
            Select::new(field_key, &options)
                .appearance(SelectAppearance::Field)
                .fill()
                .label(name.clone())
                .current(Some(current))
                .open(cf.select_open)
                .disabled(!ready)
                .on_toggle(move |s: &mut State| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        row.select_open = !row.select_open;
                    }
                })
                .on_close(move |s: &mut State| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        row.select_open = false;
                    }
                })
                .on_choose(move |s: &mut State, picked: &str, _| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        let idx = options_for_choose.iter().position(|o| o == picked);
                        let val = if idx == Some(0) { "" } else { picked };
                        row.draft = TextEdit::new(val);
                        row.select_open = false;
                    }
                })
                .build(kit, overlays)
        }
        "rating" => {
            let sel = cf
                .draft
                .text
                .trim()
                .parse::<f64>()
                .ok()
                .map(|n| ((n / 2.0).round() as usize).clamp(0, 5))
                .unwrap_or(0);
            row().child(segmented_control(
                field_key,
                name.clone(),
                &["None", "★", "★★", "★★★", "★★★★", "★★★★★"],
                sel,
                p,
                ready,
                move |s, idx, _| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        let val = if idx == 0 {
                            String::new()
                        } else {
                            (idx * 2).to_string()
                        };
                        row.draft = TextEdit::new(val);
                    }
                },
            ))
        }
        "comments" => multiline_field(&cf.draft, field_key, name.clone(), p, ready, move |s| {
            if let Some(ed) = s.editor.as_mut()
                && let Some(row) = ed.custom.get_mut(i)
            {
                &mut row.draft
            } else {
                &mut s.scratch_edit
            }
        }),
        "int" | "float" => {
            let is_int = cf.kind == "int";
            let is_series_index = key.ends_with("_index");
            let empty_num = NumberFieldState::empty();
            let num_state = cf.number.as_ref().unwrap_or(&empty_num);
            let mut nf = NumberField::new(num_state)
                .label(name.clone())
                .step(1.0)
                .stepper(true)
                .width(None)
                .caret_color(p.primary)
                .disabled(!ready)
                .on_edit(move |s: &mut State| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                        && let Some(num) = row.number.as_mut()
                    {
                        num
                    } else {
                        &mut s.scratch_number
                    }
                })
                .on_change(move |s: &mut State, val: Option<f64>| {
                    if let Some(ed) = s.editor.as_mut()
                        && let Some(row) = ed.custom.get_mut(i)
                    {
                        let txt = val
                            .map(|v| {
                                if is_int {
                                    (v.round() as i64).to_string()
                                } else {
                                    v.to_string()
                                }
                            })
                            .unwrap_or_default();
                        row.draft = TextEdit::new(txt);
                        if let Some(num) = row.number.as_ref() {
                            row.number_synced = num.text().to_owned();
                        }
                    }
                });
            if is_int {
                nf = nf.integer();
            } else if is_series_index {
                nf = nf.min(0.0).decimals(2).allow_empty(false);
            }
            nf.build(kit).key(field_key)
        }
        _ => {
            supports_suggestions = true;
            if let Some(picker) = value_picker_combobox(editor, key, name, p, ready, overlays) {
                header = header.child(picker);
            }
            text_field(&cf.draft, field_key, name.clone(), "", p, ready, move |s| {
                if let Some(ed) = s.editor.as_mut()
                    && let Some(row) = ed.custom.get_mut(i)
                {
                    &mut row.draft
                } else {
                    &mut s.scratch_edit
                }
            })
        }
    };

    let mut custom_box = col()
        .key(format!("custom-wrap-{key}"))
        .w_full()
        .gap(4.)
        .child(header)
        .child(input);
    if supports_suggestions {
        let key_focus = key.clone();
        custom_box = custom_box.on_focus_within_change(move |s: &mut State, within, _| {
            if let Some(ed) = s.editor.as_mut() {
                if within {
                    ed.focused_field = Some(key_focus.clone());
                } else if ed.focused_field.as_deref() == Some(key_focus.as_str()) {
                    ed.focused_field = None;
                }
            }
        });
        if let Some(tray) = suggestion_tray(editor, key, p, ready) {
            custom_box = custom_box.child(tray);
        }
    }
    custom_box
}

fn cover_art_card(editor: &Editor, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    let mut art = card(p)
        .key("cover-drop-target")
        .w_full()
        .shrink_by(0.)
        .padding(18.)
        .gap(12.)
        .accepts_extensions(&["jpg", "jpeg", "png", "webp", "gif", "bmp", "tiff"])
        .on_drop_hover(|s: &mut State, over, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.drop_hover_cover = over;
            }
        })
        .on_drop_files(|s: &mut State, files, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.drop_hover_cover = false;
            }
            if !s.busy
                && let Some(first) = files.first()
            {
                let _ = s.set_cover_draft(Some(first.clone()));
            }
        })
        .child(section("Cover art", p));
    if editor.drop_hover_cover {
        art = art.border(2., p.primary).child(badge(
            "Drop image to set as cover",
            BadgeTone::Primary,
            p,
        ));
    }
    if let Some(img) = &editor.preview {
        let mut preview_box = col()
            .key("cover-preview-box")
            .w_full()
            .py(14.)
            .gap(8.)
            .radius(12.)
            .fill(p.surface_container_high)
            .border(1., p.outline_variant)
            .center()
            .child(
                col()
                    .w(128.)
                    .h(192.)
                    .radius(6.)
                    .shadow(2., 10., p.shadow)
                    .child(
                        el().w(128.)
                            .h(192.)
                            .radius(6.)
                            .pixels_fit(img.pixels(), rune::SurfaceFit::Fit),
                    ),
            );
        if let Some((w, h)) = editor.cover_dims {
            preview_box = preview_box.child(muted(format!("{w} × {h} px"), p));
        }
        art = art.child(preview_box);
    } else {
        art = art.child(
            col()
                .key("cover-empty-box")
                .w_full()
                .h(140.)
                .radius(12.)
                .fill(p.surface_container_high)
                .border(1., p.outline_variant)
                .center()
                .child(muted("No cover image", p)),
        );
    }
    art = art
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    tonal_button("replace-cover", "Choose image…", p, ready, |_, tx| {
                        tx.open_file(
                            dialog("Choose a book cover")
                                .filter("Cover images", &["jpg", "jpeg", "png", "webp"]),
                            |s: &mut State, answer, _| {
                                if let Some(path) = s.picked(answer) {
                                    let _ = s.set_cover_draft(Some(path));
                                }
                            },
                        )
                    })
                    .grow(1.),
                )
                .child(
                    button("generate-cover", "Generate", p, ready, |s, _| {
                        s.change_cover("generate")
                    })
                    .grow(1.),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    button("paste-cover", "Paste cover", p, ready, |_, tx| {
                        State::paste_cover_from_clipboard(tx)
                    })
                    .grow(1.),
                )
                .child(
                    button(
                        "copy-cover",
                        "Copy cover",
                        p,
                        ready && editor.preview.is_some(),
                        |s, _| s.copy_cover_to_clipboard(),
                    )
                    .grow(1.),
                ),
        );
    if let Some((_, editions)) = &editor.editions {
        let mut list = col()
            .key("metadata-editions")
            .w_full()
            .gap(8.)
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Matching editions", p));
        for (index, edition) in editions.iter().enumerate() {
            let description = ["title", "authors", "publisher", "pubdate"]
                .into_iter()
                .filter_map(|k| edition.values.get(k))
                .chain(edition.identifiers.get("isbn"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
            list = list.child(button(
                &format!("metadata-edition-{index}"),
                &description,
                p,
                ready,
                move |s, _| s.select_edition(index),
            ));
        }
        art = art.child(list);
    }
    if editor.kindle_editions.len() > 1 {
        let mut list = col()
            .key("metadata-kindle-editions")
            .w_full()
            .gap(8.)
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Kindle editions", p));
        for (i, (label, path)) in editor.kindle_editions.iter().enumerate() {
            let selected = path.clone();
            list = list.child(button(
                &format!("kindle-edition-{i}"),
                label,
                p,
                ready,
                move |s, _| {
                    let _ = s.set_cover_draft(Some(selected.clone()));
                },
            ));
        }
        art = art.child(list);
    }
    if editor.cover_path.is_some() {
        art = art.child(
            col()
                .key("metadata-cover-tools")
                .w_full()
                .gap(8.)
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .child(
                            button("rotate-left", "Rotate left", p, ready, |s, _| {
                                s.change_cover("rotate-left")
                            })
                            .grow(1.),
                        )
                        .child(
                            button("rotate", "Rotate right", p, ready, |s, _| {
                                s.change_cover("rotate")
                            })
                            .grow(1.),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .child(
                            button("trim-cover", "Trim borders", p, ready, |s, _| {
                                s.change_cover("trim")
                            })
                            .grow(1.),
                        )
                        .child(
                            button("save-cover-file", "Save cover…", p, ready, |_, tx| {
                                let opts = rune::FileDialogOptions {
                                    file_name: Some("cover.jpg".to_owned()),
                                    ..dialog("Save cover image")
                                };
                                tx.save_file(opts, |s: &mut State, answer, _| {
                                    if let Some(dest) = s.picked(answer)
                                        && let Some(src) =
                                            s.editor.as_ref().and_then(|e| e.cover_path.clone())
                                    {
                                        let root = s.root();
                                        s.run("Saving cover…", move || {
                                            actions::save_cover_copy(root.as_deref(), &src, &dest)?;
                                            Ok(Update::Notice(
                                                format!("Saved cover to {}.", dest.display()),
                                                theme::StatusLevel::Success,
                                            ))
                                        });
                                    }
                                });
                            })
                            .grow(1.),
                        ),
                )
                .child(
                    Field::new()
                        .label("Crop (x, y, width, height in px)")
                        .control(
                            row()
                                .w_full()
                                .gap(6.)
                                .center_y()
                                .child(
                                    text_field(
                                        &editor.crop_box,
                                        "crop-box",
                                        "Crop rectangle",
                                        "0, 0, width, height",
                                        p,
                                        ready,
                                        |s: &mut State| {
                                            if let Some(ed) = s.editor.as_mut() {
                                                &mut ed.crop_box
                                            } else {
                                                &mut s.scratch_edit
                                            }
                                        },
                                    )
                                    .grow(1.)
                                    .min_w(0.),
                                )
                                .child(button("crop", "Crop", p, ready, |s, _| {
                                    s.change_cover("crop")
                                })),
                        )
                        .build(kit),
                )
                .child(
                    row().w_full().pt(2.).child(
                        danger_button("remove-cover", "Remove cover", p, ready, false, |s, _| {
                            let _ = s.set_cover_draft(None);
                        })
                        .grow(1.),
                    ),
                ),
        );
    }
    if !editor.book_formats.is_empty() {
        let fmt_labels: Vec<&str> = editor
            .book_formats
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        let fmt_picker = segmented_control(
            "meta-formats",
            "Source format",
            &fmt_labels,
            editor
                .selected_format
                .min(fmt_labels.len().saturating_sub(1)),
            p,
            ready,
            |s, idx, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.selected_format = idx;
                }
            },
        );
        art = art.child(
            col()
                .key("metadata-from-format")
                .w_full()
                .gap(8.)
                .child(Divider::horizontal().build(kit).opacity(0.5))
                .child(section("From book format", p))
                .child(fmt_picker)
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .child(
                            button("extract-meta-format", "Read metadata", p, ready, |s, _| {
                                s.extract_from_format(false)
                            })
                            .grow(1.),
                        )
                        .child(
                            button("extract-cover-format", "Extract cover", p, ready, |s, _| {
                                s.extract_from_format(true)
                            })
                            .grow(1.),
                        ),
                ),
        );
    }
    art.child(
        col()
            .key("metadata-download-section")
            .w_full()
            .gap(12.)
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Download metadata", p))
            .child(muted(
                "Look up bibliographic fields and covers from configured sources before saving.",
                p,
            ))
            .child(
                row().w_full().child(
                    tonal_button("lookup-all", "Configured sources", p, ready, |s, _| {
                        s.download_metadata(None)
                    })
                    .grow(1.),
                ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.)
                    .child(
                        button("lookup-amazon", "Amazon", p, ready, |s, _| {
                            s.download_metadata(Some("Amazon.com"))
                        })
                        .grow(1.),
                    )
                    .child(
                        button("lookup-google", "Google Books", p, ready, |s, _| {
                            s.download_metadata(Some("Google"))
                        })
                        .grow(1.),
                    ),
            )
            .child(
                row().w_full().child(
                    button(
                        "lookup-kindle-hires",
                        "Download Kindle covers",
                        p,
                        ready,
                        |s, _| s.download_metadata(Some(bindery_providers::KINDLE_COVERS)),
                    )
                    .grow(1.),
                ),
            ),
    )
}

fn metadata_top_bar(s: &State, editor: &Editor, p: Palette, ready: bool) -> El {
    let title_preview = editor.fields[0].text.trim();
    let has_prev = s.adjacent_book_id(editor.book_id, -1).is_some();
    let has_next = s.adjacent_book_id(editor.book_id, 1).is_some();
    let mut bar = row()
        .w_full()
        .center_y()
        .gap(10.)
        .child(headline("Edit metadata", p));
    if !title_preview.is_empty() {
        let shown_title = if title_preview.chars().count() > 36 {
            let prefix: String = title_preview.chars().take(36).collect();
            format!("{prefix}…")
        } else {
            title_preview.to_owned()
        };
        bar = bar.child(row().key("metadata-title-badge").max_w(260.).child(badge(
            shown_title,
            BadgeTone::Neutral,
            p,
        )));
    }
    bar = bar.child(el().key("metadata-bar-spacer").grow(1.));
    if has_prev || has_next {
        bar = bar.child(
            row()
                .key("metadata-prev-next")
                .gap(6.)
                .center_y()
                .child(button(
                    "edit-prev-book",
                    "← Previous",
                    p,
                    ready && has_prev,
                    |s, _| s.step_edit(-1),
                ))
                .child(button(
                    "edit-next-book",
                    "Next →",
                    p,
                    ready && has_next,
                    |s, _| s.step_edit(1),
                )),
        );
    }
    if editor.is_dirty() {
        bar = bar.child(button("revert-metadata", "Revert", p, ready, |s, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.revert_draft(s.images.as_ref());
            }
            s.set_info("Reverted unsaved changes.");
        }));
    }
    bar.child(button("cancel", "Cancel", p, ready, |s, _| {
        if let Some(ed) = s.editor.as_mut()
            && ed.is_dirty()
            && !ed.confirm_discard
        {
            ed.confirm_discard = true;
            return;
        }
        s.editor = None;
        s.pending_edit_book = None;
        s.focused_inputs.clear();
        s.clear_message();
    }))
    .child(filled_button("save", "Save changes", p, ready, |s, _| {
        s.save_metadata()
    }))
}

pub(crate) fn view(s: &State, editor: &Editor, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let fields = metadata_fields_card(editor, p, ready, overlays);
    let art = cover_art_card(editor, p, ready);
    let bar = metadata_top_bar(s, editor, p, ready);

    let mut root = col()
        .key("screen-metadata")
        .w_full()
        .h_full()
        .fill(p.surface)
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if (k.mods.cmd || k.mods.ctrl)
                && !k.mods.shift
                && !k.mods.alt
                && matches!(&k.key, rune::Key::Text(ch) if ch.eq_ignore_ascii_case("s"))
            {
                s.save_metadata();
                return true;
            }
            if matches!(k.key, rune::Key::Escape) {
                if s.editor.as_ref().is_some_and(Editor::has_open_popover) {
                    return false;
                }
                if let Some(ed) = s.editor.as_mut()
                    && ed.is_dirty()
                    && !ed.confirm_discard
                {
                    ed.confirm_discard = true;
                    return true;
                }
                s.editor = None;
                s.pending_edit_book = None;
                s.focused_inputs.clear();
                s.clear_message();
                true
            } else {
                false
            }
        })
        .child(top_bar(bar, p));
    if editor.confirm_discard {
        root = root.child(
            row()
                .key("metadata-confirm-discard")
                .w_full()
                .px(16.)
                .pt(12.)
                .child(
                    Card::new()
                        .accent(p.error)
                        .title("Discard unsaved changes?", Some(&theme::WARNING_ICON))
                        .description("Discard unsaved metadata and cover changes?")
                        .action(danger_button(
                            "metadata-discard-yes",
                            "Discard changes",
                            p,
                            ready,
                            true,
                            |s, _| {
                                s.editor = None;
                                s.pending_edit_book = None;
                                s.focused_inputs.clear();
                                s.clear_message();
                            },
                        ))
                        .action(button(
                            "metadata-discard-no",
                            "Keep editing",
                            p,
                            ready,
                            |s, _| {
                                if let Some(ed) = s.editor.as_mut() {
                                    ed.confirm_discard = false;
                                }
                            },
                        ))
                        .build(kit)
                        .fill(p.surface_container)
                        .border(1., p.error.alpha(0.45)),
                ),
        );
    }
    root = root.child(
        row()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .gap(16.)
            .child(
                col()
                    .key("metadata-fields-scroll")
                    .grow(1.)
                    .min_w(0.)
                    .min_h(0.)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(fields)
                    .scroll_bar(kit),
            )
            .child(
                col()
                    .key("metadata-cover-scroll")
                    .w(340.)
                    .min_h(0.)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(art)
                    .scroll_bar(kit),
            ),
    );
    if !s.message.is_empty() {
        root = root.child(
            row()
                .key("metadata-status")
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.message_level, s.busy, p)),
        );
    }
    root
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod metadata_tests;
