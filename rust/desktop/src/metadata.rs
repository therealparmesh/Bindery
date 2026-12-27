//! Draft metadata and staged covers. A lookup or a cover transform never commits a library edit.
use crate::{
    Book, Library, State, Update,
    actions::{self, Result},
    cover,
    theme::{self, Palette},
    ui::{
        button, danger_button, field_label, filled_button, headline, muted, section,
        segmented_control, text_field, title_sm,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, el, row};
use rune_kit::{
    Callout, Collapsible, DateFieldState, Divider, Field, NumberField, NumberFieldState, ScrollBar,
    Toolbar,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

mod cover_art;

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
        "authors" => "Separate multiple authors with &",
        "tags" => "Separate tags with commas",
        "identifiers" => "e.g. isbn:9780143127741",
        "languages" => "e.g. eng, fra",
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

pub(crate) fn categories_completion_values(
    cats: &bindery_catalogue::library::Categories,
    field: &str,
) -> Vec<String> {
    match field {
        "authors" => cats.authors.iter().map(|(k, _)| k.clone()).collect(),
        "series" => cats.series.iter().map(|(k, _)| k.clone()).collect(),
        "tags" => cats.tags.iter().map(|(k, _)| k.clone()).collect(),
        "publisher" => cats.publishers.iter().map(|(k, _)| k.clone()).collect(),
        "languages" => {
            let mut langs: Vec<String> = cats.languages.iter().map(|(k, _)| k.clone()).collect();
            for code in COMMON_LANGUAGES {
                if !langs.iter().any(|l| l.eq_ignore_ascii_case(code)) {
                    langs.push(code.to_owned());
                }
            }
            langs
        }
        k if k.starts_with('#') => cats
            .custom
            .get(k)
            .map(|v| v.iter().map(|(name, _)| name.clone()).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Default)]
struct CompletionCatalog {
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
            authors: categories_completion_values(cats, "authors"),
            series: categories_completion_values(cats, "series"),
            tags: cats.tags.clone(),
            publishers: categories_completion_values(cats, "publisher"),
            languages: categories_completion_values(cats, "languages"),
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

struct CustomField {
    key: String,
    name: String,
    kind: String,
    is_series_index: bool,
    allow_half_stars: bool,
    enum_values: Vec<String>,
    original: String,
    draft: TextEdit,
    date: Option<DateFieldState>,
    number: Option<NumberFieldState>,
    number_synced: String,
    select_state: rune_kit::SelectState,
}

impl CustomField {
    fn new(
        key: String,
        name: String,
        kind: String,
        is_series_index: bool,
        allow_half_stars: bool,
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
            is_series_index,
            allow_half_stars,
            enum_values,
            original,
            draft,
            date,
            number,
            number_synced,
            select_state: rune_kit::SelectState::new(),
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

    fn live_text(&self) -> &str {
        if let Some(nf) = &self.number
            && nf.text() != self.number_synced
        {
            return nf.text();
        }
        self.draft.text.as_str()
    }

    fn is_dirty(&self) -> bool {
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
    custom: Vec<CustomField>,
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
    kindle_editions: Vec<KindleEditionCover>,
    original_cover: Option<PathBuf>,
    preview: Option<rune::Image>,
    crop_box: TextEdit,
    scratch: Option<ScratchDir>,
    generation: usize,
    last_lookup: Option<(LookupQuery, std::time::Instant, Downloaded)>,
    lookup_diff: Vec<(String, String, String, String)>,
    lookup_prev_cover: Option<Option<PathBuf>>,
    lookup_downloaded_cover: Option<PathBuf>,
    pub(super) cover_tools_open: bool,
    pub(crate) copy_cover_state: rune_kit::CopyButtonState,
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

#[derive(Clone)]
struct KindleEditionCover {
    asin: String,
    dimensions: (u32, u32),
    path: PathBuf,
}

#[derive(Clone, Default)]
pub(crate) struct Downloaded {
    choices: Vec<bindery_providers::BookMetadata>,
    preferences: bindery_providers::ApplyPreferences,
    values: Values,
    cover: Option<PathBuf>,
    notices: Vec<String>,
    kindle_editions: Vec<KindleEditionCover>,
    from_edition_choice: bool,
}

#[cfg(test)]
impl State {
    pub(crate) fn test_apply_lookup_values(
        &mut self,
        book_id: i64,
        values: BTreeMap<String, String>,
    ) {
        self.received_lookup(
            book_id,
            LookupQuery {
                title: String::new(),
                authors: String::new(),
                identifiers: String::new(),
                source: None,
            },
            Downloaded {
                values,
                ..Default::default()
            },
        );
    }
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
        bindery_formats::join_authors(&book.authors),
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

fn ends_with_unescaped_amp(text: &str) -> bool {
    let trailing = text
        .trim_end()
        .chars()
        .rev()
        .take_while(|&c| c == '&')
        .count();
    trailing % 2 == 1
}

fn active_token_with_sep(
    key: &str,
    text: &str,
    multi_comma: bool,
    is_names: bool,
) -> (Vec<String>, String) {
    if key == "authors" || (multi_comma && is_names) {
        let mut parts = bindery_formats::split_authors(text);
        if ends_with_unescaped_amp(text) {
            (parts, String::new())
        } else {
            let tail = parts.pop().unwrap_or_default();
            (parts, tail)
        }
    } else if key == "tags" || key == "languages" || multi_comma {
        let mut parts: Vec<String> = text.split(',').map(|s| s.trim().to_owned()).collect();
        let tail = parts.pop().unwrap_or_default();
        let existing: Vec<String> = parts.into_iter().filter(|s| !s.is_empty()).collect();
        (existing, tail)
    } else {
        (Vec::new(), text.trim().to_owned())
    }
}

fn rank_completions(
    candidates: &[String],
    existing: &[String],
    query: &str,
    limit: usize,
) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let existing_lower: Vec<String> = existing.iter().map(|e| e.to_lowercase()).collect();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for item in candidates {
        let lower = item.to_lowercase();
        if existing_lower.iter().any(|e| e == &lower) {
            continue;
        }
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
    is_names: bool,
    limit: usize,
) -> Vec<String> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let (existing, tail) = active_token_with_sep(key, current, multi_comma, is_names);
    rank_completions(candidates, &existing, &tail, limit)
}

/// Merge `chosen` into a single- or multi-value metadata field.
/// When `replace_tail` is `true`, replaces the in-progress last token (autocomplete);
/// when `false`, appends onto existing items without replacing the last complete item.
pub(crate) fn merge_field_value(
    key: &str,
    current: &str,
    chosen: &str,
    multi_comma: bool,
    is_names: bool,
    replace_tail: bool,
) -> String {
    if key == "authors" || (multi_comma && is_names) {
        let mut existing = if replace_tail {
            active_token_with_sep(key, current, multi_comma, is_names).0
        } else {
            bindery_formats::split_authors(current)
        };
        let chosen_lower = chosen.to_lowercase();
        if !existing.iter().any(|e| e.to_lowercase() == chosen_lower) {
            existing.push(chosen.to_owned());
        }
        bindery_formats::join_authors(&existing)
    } else if key == "tags" || key == "languages" || multi_comma {
        let mut existing = if replace_tail {
            active_token_with_sep(key, current, multi_comma, false).0
        } else {
            current
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let chosen_lower = chosen.to_lowercase();
        if !existing.iter().any(|e| e.to_lowercase() == chosen_lower) {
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

    #[cfg(test)]
    pub(crate) fn custom_number_mut(&mut self, key: &str) -> Option<&mut NumberFieldState> {
        self.custom
            .iter_mut()
            .find(|c| c.key == key)
            .and_then(|c| c.number.as_mut())
    }

    #[cfg(test)]
    pub(crate) fn custom_select_is_open(&self, key: &str) -> bool {
        self.custom
            .iter()
            .find(|c| c.key == key)
            .is_some_and(|c| c.select_state.is_open())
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
                c.select_state.is_open()
                    || c.date.as_ref().is_some_and(DateFieldState::is_picker_open)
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
        completion_suggestions(
            key,
            self.field_text(key),
            &candidates,
            self.is_multi_custom(key),
            self.is_names_custom(key),
            limit,
        )
    }

    fn apply_choice(&mut self, key: &str, chosen: &str, next_series: Option<f64>, append: bool) {
        let current = self.field_text(key).to_owned();
        let multi_custom = self.is_multi_custom(key);
        let is_names = self.is_names_custom(key);
        let next_value = merge_field_value(key, &current, chosen, multi_custom, is_names, !append);
        self.set_field_text(key, next_value);
        if key == "series"
            && let Some(idx) = next_series
            && self.original["series"].to_lowercase() != chosen.to_lowercase()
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

    fn toggle_tag(&mut self, tag: &str) {
        let mut tags: Vec<String> = self
            .value("tags")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let needle = tag.to_lowercase();
        if let Some(pos) = tags.iter().position(|t| t.to_lowercase() == needle) {
            tags.remove(pos);
        } else {
            tags.push(tag.to_owned());
        }
        self.set_field_text("tags", tags.join(", "));
    }

    pub(crate) fn has_tag(&self, tag: &str) -> bool {
        let needle = tag.to_lowercase();
        self.value("tags")
            .split(',')
            .map(str::trim)
            .any(|t| t.to_lowercase() == needle)
    }

    pub(crate) fn swap_title_author(&mut self) {
        let title = self.value("title").to_owned();
        let authors = self.value("authors").to_owned();
        if title.trim().is_empty() && authors.trim().is_empty() {
            return;
        }
        let lang = self
            .value("languages")
            .split(',')
            .map(str::trim)
            .find(|s| !s.is_empty())
            .map(str::to_owned);
        let old_authors = bindery_formats::split_authors(&authors);
        let old_title_sort = bindery_catalogue::title_sort_for_language(&title, lang.as_deref());
        let old_author_sort = bindery_catalogue::default_author_sort(&old_authors);
        let refresh_title_sort = self.value("title_sort").trim().is_empty()
            || self.value("title_sort") == old_title_sort;
        let refresh_author_sort = self.value("author_sort").trim().is_empty()
            || self.value("author_sort") == old_author_sort;

        let new_title = old_authors.join(" & ");
        let new_authors = bindery_formats::split_authors(&title);
        self.set_field_text("title", new_title);
        self.set_field_text("authors", bindery_formats::join_authors(&new_authors));
        if refresh_title_sort {
            self.compute_title_sort();
        }
        if refresh_author_sort {
            self.set_field_text(
                "author_sort",
                bindery_catalogue::default_author_sort(&new_authors),
            );
        }
    }

    fn compute_title_sort(&mut self) {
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
        let half_star_cols: BTreeSet<String> = if lib
            .custom_columns
            .iter()
            .any(|c| c.editable && c.kind == "rating")
        {
            bindery_catalogue::custom::device_fields(root, None)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(k, v)| {
                    (v["display"]["allow_half_stars"].as_bool() == Some(true)).then_some(k)
                })
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut custom = Vec::new();
        for c in lib.custom_columns.iter().filter(|c| c.editable) {
            let value = match book.extra.get(&c.key) {
                Some(vals) if c.multiple => {
                    if c.separator == " & " {
                        bindery_formats::join_authors(vals)
                    } else {
                        vals.join(&c.separator)
                    }
                }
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
            let allow_half_stars = c.kind == "rating" && half_star_cols.contains(&c.key);
            custom.push(CustomField::new(
                c.key.clone(),
                c.name.clone(),
                c.kind.clone(),
                false,
                allow_half_stars,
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
                    true,
                    false,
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
            cover_tools_open: false,
            copy_cover_state: rune_kit::CopyButtonState::new(),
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

    #[cfg(test)]
    pub(crate) fn test_set_lookup_diff(&mut self, rows: Vec<(String, String, String, String)>) {
        self.lookup_diff = rows;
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
            c.select_state.close();
            if let Some(df) = c.date.as_mut() {
                df.close_picker();
            }
            c.sync_typed_state();
        }
        self.cover_path = self.original_cover.clone();
        self.preview = self
            .cover_path
            .as_deref()
            .and_then(|p| images.map(|cache| cover::preview_image(cache, p, 300., 2.)));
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
        self.focused_field = None;
        for combo in self.pick_combos.values_mut() {
            combo.close();
        }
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

    fn custom_series_parent_empty(&self, idx_key: &str) -> bool {
        idx_key
            .strip_suffix("_index")
            .is_some_and(|parent| self.value(parent).trim().is_empty())
    }

    pub(crate) fn changes(&self) -> Result<actions::MetadataChanges> {
        if self.value("title").trim().is_empty() {
            return Err("Enter a book title.".into());
        }
        let mut changes = actions::MetadataChanges::default();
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
                changes.fields.insert((*key).to_owned(), trimmed.to_owned());
                continue;
            }
            if self.original[*key] == field.text {
                continue;
            }
            match *key {
                "rating" => {
                    let trimmed = field.text.trim();
                    if !trimmed
                        .parse::<f64>()
                        .is_ok_and(|v| (0.0..=5.0).contains(&v))
                    {
                        return Err("Enter a rating between 0 and 5.".into());
                    }
                    changes.fields.insert((*key).to_owned(), trimmed.to_owned());
                    continue;
                }
                "identifiers" if bindery_formats::split_identifier_pairs(&field.text).is_err() => {
                    return Err(
                        "Enter identifiers like isbn:9780143127741, separated by commas.".into(),
                    );
                }
                _ => {}
            }
            changes.fields.insert((*key).to_owned(), field.text.clone());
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
                        if c.is_series_index
                            && trimmed.is_empty()
                            && self.custom_series_parent_empty(&c.key) =>
                    {
                        continue;
                    }
                    "float"
                        if c.is_series_index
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
                changes.fields.insert(c.key.clone(), out.to_owned());
            }
        }
        if self.cover_path != self.original_cover {
            changes.cover = Some(self.cover_path.clone());
        }
        Ok(changes)
    }
}

fn parse_valid_identifier_pairs(raw: &str) -> Vec<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Ok(pairs) = bindery_formats::split_identifier_pairs(trimmed) {
        return pairs;
    }
    let mut offset = 0;
    for seg in trimmed.split(',') {
        let seg_trimmed = seg.trim();
        if !seg_trimmed.is_empty()
            && bindery_formats::split_identifier_pairs(seg_trimmed)
                .is_ok_and(|pairs| !pairs.is_empty())
            && let Ok(pairs) = bindery_formats::split_identifier_pairs(&trimmed[offset..])
        {
            return pairs;
        }
        offset += seg.len() + 1;
    }
    Vec::new()
}

fn provider_query(query: &LookupQuery) -> bindery_providers::Lookup {
    let identifiers = parse_valid_identifier_pairs(&query.identifiers)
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
        return Err(
            "No matching editions found. Check the title, author, or ISBN and try again.".into(),
        );
    };
    let mut result = stage_download(book, &dir)?;
    result.preferences = providers.desktop_apply_preferences();
    Ok(result)
}

fn stage_download(result: bindery_providers::BookMetadata, dir: &Path) -> Result<Downloaded> {
    let stage_image = |data: &[u8], path: PathBuf| -> Result<PathBuf> {
        cover::save_bytes_as_jpeg(data, &path)
            .map_err(|e| format!("Invalid retailer cover: {e}"))?;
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
        kindle_editions.push(KindleEditionCover {
            asin: edition.asin,
            dimensions: edition.dimensions,
            path,
        });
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
        if self.busy {
            return;
        }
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
            if let Some(lib) = &self.library
                && let Some(pos) = self
                    .matches
                    .iter()
                    .position(|&i| lib.books[i].id == target_id)
            {
                let prev_page = self.page;
                self.page = pos / crate::PAGE_SIZE;
                if self.page != prev_page {
                    self.refresh_grid_covers();
                }
            }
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

    pub(crate) fn pick_metadata_choice(&mut self, key: &str, value: &str, append: bool) {
        let next_series = if key == "series"
            && bindery_catalogue::preferences::read_tweaks()
                .get("series_index_auto_increment")
                .and_then(serde_json::Value::as_str)
                != Some("no_change")
        {
            self.library
                .as_ref()
                .map(|lib| lib.next_series_index(value))
        } else {
            None
        };
        if let Some(editor) = self.editor.as_mut() {
            editor.apply_choice(key, value, next_series, append);
        }
    }

    pub(crate) fn save_metadata(&mut self) {
        if self.busy {
            return;
        }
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
            self.flush_pending_external_files();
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

    pub(crate) fn paste_cover_from_clipboard(expected_book_id: i64, tx: &mut rune::Tx) {
        tx.read_clipboard(move |s: &mut State, content, _| {
            if s.busy
                || s.editor
                    .as_ref()
                    .is_none_or(|e| e.book_id != expected_book_id)
            {
                return;
            }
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

    fn compute_author_sort(&mut self) {
        let Some(ed) = self.editor.as_ref() else {
            return;
        };
        let book_id = ed.book_id;
        let authors = bindery_formats::split_authors(ed.value("authors"));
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
                .map(|cache| cover::preview_image(cache, p, 300., 2.))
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
                cover::save_bytes_as_jpeg(&bytes, &to)
                    .map_err(|e| format!("Invalid embedded cover: {e}"))?;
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
            e.set_field_text("authors", bindery_formats::join_authors(&meta.authors));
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

    fn cancel_metadata(&mut self) {
        if self.can_leave_editor() {
            self.discard_metadata();
        }
    }

    fn discard_metadata(&mut self) {
        self.editor = None;
        self.pending_edit_book = None;
        self.clear_message();
        self.flush_pending_external_files();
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
        let live_series_index = e.series_index_live_text().to_owned();
        for ((key, label), field) in FIELDS.iter().zip(&mut e.fields) {
            if is_field_ignored(&result.preferences.ignored, key)
                || (*key == "series_index"
                    && is_field_ignored(&result.preferences.ignored, "series"))
            {
                continue;
            }
            if let Some(value) = result.values.get(*key) {
                let before = if *key == "series_index" {
                    live_series_index.clone()
                } else {
                    field.text.clone()
                };
                if *key == "identifiers" {
                    let incoming: Vec<(String, String)> = parse_valid_identifier_pairs(value)
                        .into_iter()
                        .filter(|(k, _)| !is_identifier_ignored(&result.preferences.ignored, k))
                        .collect();
                    if incoming.is_empty() {
                        continue;
                    }
                    let mut ids = BTreeMap::new();
                    for (k, v) in parse_valid_identifier_pairs(&field.text)
                        .into_iter()
                        .chain(incoming)
                    {
                        ids.insert(k.to_lowercase(), v);
                    }
                    *field = TextEdit::new(
                        ids.into_iter()
                            .map(|(k, v)| format!("{k}:{v}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                } else if *key == "tags" {
                    let existing: Vec<_> = field
                        .text
                        .split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .collect();
                    let mut seen: BTreeSet<String> =
                        existing.iter().map(|v| v.to_lowercase()).collect();
                    let mut combined: Vec<_> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|t| !t.is_empty() && seen.insert(t.to_lowercase()))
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
        let ignore_cover = is_field_ignored(&result.preferences.ignored, "cover");
        e.kindle_editions = if ignore_cover {
            Vec::new()
        } else {
            result.kindle_editions
        };
        if !ignore_cover && let Some(image) = result.cover {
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

fn is_field_ignored(ignored: &std::collections::HashSet<String>, key: &str) -> bool {
    ignored.iter().any(|f| f.trim().eq_ignore_ascii_case(key))
}

fn is_identifier_ignored(ignored: &std::collections::HashSet<String>, scheme: &str) -> bool {
    let scheme_lower = scheme.trim().to_ascii_lowercase();
    ignored.iter().any(|raw| {
        let entry = raw.trim().to_ascii_lowercase();
        entry == "identifiers"
            || entry == "identifier:*"
            || entry
                .strip_prefix("identifier:")
                .is_some_and(|s| s.trim() == scheme_lower)
    })
}

fn field_supports_picker(key: &str) -> bool {
    matches!(
        key,
        "authors" | "series" | "tags" | "publisher" | "languages"
    )
}

fn suggestion_tray(editor: &Editor, key: &str, p: Palette, ready: bool) -> Option<El> {
    if editor.focused_field.as_deref() != Some(key) {
        return None;
    }
    let suggestions = editor.suggestions_for(key, 8);
    let key_owned = key.to_owned();
    let note = if key == "series" {
        "From your library (choosing sets next number)"
    } else {
        "From your library"
    };
    theme::suggestion_chips_panel(
        format!("suggest-{key}"),
        &format!("pick-{key}"),
        Some(note),
        suggestions,
        p,
        ready,
        move |s, picked| s.pick_metadata_choice(&key_owned, picked, false),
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
    let default_state = rune_kit::ComboboxState::default();
    let state = editor.pick_combos.get(key).unwrap_or(&default_state);
    let k_state = key.to_owned();
    let k_choose = key.to_owned();
    let current_val = editor.field_text(key).trim().to_owned();
    theme::pick_value_combobox(
        theme::PickComboboxSpec {
            combo_key: format!("combo-pick-{key}"),
            trigger_key: format!("toggle-pick-{key}"),
            label: format!("Pick existing {label}"),
            search_placeholder: format!("Filter {label}…"),
            current: (!current_val.is_empty()).then_some(current_val.as_str()),
            disabled: !ready,
            p,
        },
        &values,
        state,
        move |s: &mut State| {
            if let Some(ed) = s.editor.as_mut() {
                ed.pick_combos.entry(k_state.clone()).or_default()
            } else {
                &mut s.scratch_combo
            }
        },
        move |s: &mut State, picked: &str, _| {
            s.pick_metadata_choice(&k_choose, picked, true);
        },
        overlays,
    )
}

fn labeled_field(editor: &Editor, i: usize, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let key = FIELDS[i].0;
    let input = metadata_input(editor, i, p, ready, overlays);
    let header = metadata_header(editor, i, p, ready, overlays);
    let mut field = col()
        .key(format!("field-wrap-{key}"))
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(header)
        .child(input);
    if field_supports_picker(key) {
        field = with_suggestions(field, editor, key, p, ready);
    }
    if key == "tags" && !editor.catalog.tags.is_empty() {
        field = field.child(tag_manager(editor, p, ready));
    }
    field
}

fn with_suggestions(field: El, editor: &Editor, key: &str, p: Palette, ready: bool) -> El {
    let focus_key = key.to_owned();
    let field = field.on_focus_within_change(move |s: &mut State, within, _| {
        let Some(ed) = s.editor.as_mut() else { return };
        if within {
            ed.focused_field = Some(focus_key.clone());
        } else if ed.focused_field.as_deref() == Some(&focus_key) {
            ed.focused_field = None;
        }
    });
    match suggestion_tray(editor, key, p, ready) {
        Some(tray) => field.child(tray),
        None => field,
    }
}

fn metadata_input(
    editor: &Editor,
    i: usize,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let (key, label) = FIELDS[i];
    let kit = theme::kit_ref(p);
    let field_key = format!("field-{i}");
    match key {
        "comments" => theme::prose_field(&editor.fields[i], field_key, label, p, ready, move |s| {
            s.metadata_text_mut(i)
        }),
        "series_index" => NumberField::new(&editor.series_index_field)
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
                s.editor
                    .as_mut()
                    .map(|ed| &mut ed.series_index_field)
                    .unwrap_or(&mut s.scratch_number)
            })
            .on_change(move |s: &mut State, val: Option<f64>| {
                if let Some(ed) = s.editor.as_mut() {
                    let txt = val
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| ed.series_index_field.text().to_owned());
                    ed.fields[i] = TextEdit::new(txt);
                    ed.series_index_synced = ed.series_index_field.text().to_owned();
                }
            })
            .build(kit)
            .key(field_key),
        "pubdate" => theme::date_field(
            &editor.pubdate_field,
            field_key,
            label,
            ready,
            |s: &mut State| {
                s.editor
                    .as_mut()
                    .map(|ed| &mut ed.pubdate_field)
                    .unwrap_or(&mut s.scratch_date)
            },
        )
        .on_change(move |s: &mut State, date: Option<rune_kit::DateValue>| {
            if let Some(ed) = s.editor.as_mut() {
                ed.fields[i] = TextEdit::new(date.map(|d| d.to_string()).unwrap_or_default());
            }
        })
        .build(kit, overlays),
        _ => text_field(
            &editor.fields[i],
            field_key,
            label,
            field_placeholder(key),
            p,
            ready,
            move |s| s.metadata_text_mut(i),
        ),
    }
}

fn metadata_header(
    editor: &Editor,
    i: usize,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let (key, label) = FIELDS[i];
    let mut header = row()
        .w_full()
        .min_h(theme::ACTION_HEIGHT)
        .center_y()
        .gap(8.)
        .child(field_label(label, p).grow(1.).min_w(0.).truncate());

    if key != "tags"
        && field_supports_picker(key)
        && let Some(picker) = value_picker_combobox(editor, key, label, p, ready, overlays)
    {
        header = header.child(picker);
    }
    match key {
        "title_sort" => header.child(button(
            "compute-title-sort",
            "Calculate",
            p,
            ready,
            |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.compute_title_sort();
                }
            },
        )),
        "author_sort" => header.child(button(
            "compute-author-sort",
            "Calculate",
            p,
            ready,
            |s, _| s.compute_author_sort(),
        )),
        "comments"
            if editor.fields[i].text.contains('<') && editor.fields[i].text.contains('>') =>
        {
            header.child(button(
                "comments-strip-html",
                "Remove formatting",
                p,
                ready,
                move |s, _| {
                    if let Some(ed) = s.editor.as_mut() {
                        let cleaned = crate::ui::strip_html_description(&ed.fields[i].text);
                        ed.set_field_text("comments", cleaned);
                    }
                },
            ))
        }
        "pubdate" => header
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
            })),
        _ => header,
    }
}

fn tag_manager(editor: &Editor, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    let mut tag_chips = row().w_full().gap(8.).flex_wrap();
    for (idx, (tag, count)) in editor.catalog.tags.iter().enumerate() {
        let tag = tag.clone();
        tag_chips = tag_chips.child(
            rune_kit::Checkbox::new(editor.has_tag(&tag))
                .label(format!("{tag} ({count})"))
                .disabled(!ready)
                .on_toggle(move |s: &mut State| {
                    if let Some(ed) = s.editor.as_mut() {
                        ed.toggle_tag(&tag);
                    }
                })
                .build(kit)
                .key(format!("tag-mgr-{idx}")),
        );
    }
    let drawer = theme::inset_panel(p)
        .key("tag-manager-drawer")
        .child(muted("Select tags for this book:", p))
        .child(tag_chips);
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
        .key("toggle-tag-manager")
}

fn rating_picker(editor: &Editor, p: Palette, ready: bool) -> El {
    let current = editor.value("rating").trim().parse::<f64>().unwrap_or(0.0);
    let selected = if current <= 0.0 {
        0
    } else {
        (current.round() as usize).clamp(1, 5)
    };
    let stars = theme::rating_segmented(
        "rating-picker",
        "Book rating",
        false,
        selected,
        p,
        ready,
        |s, idx, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.set_field_text("rating", idx.to_string());
            }
        },
    );
    let raw_rating = editor.value("rating").trim();
    let has_fractional = current > 0.0 && current.fract().abs() > 1e-6;
    let original_fractional = editor
        .original
        .get("rating")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .is_some_and(|v| v > 0.0 && v.fract().abs() > 1e-6);
    let show_raw = has_fractional
        || original_fractional
        || !matches!(raw_rating, "" | "0" | "1" | "2" | "3" | "4" | "5");
    let mut controls = row().w_full().gap(8.).center_y().flex_wrap().child(stars);
    if show_raw {
        controls = controls.child(el().grow(1.)).child(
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
            .w(72.),
        );
    }
    Field::new()
        .label("Rating")
        .control(controls)
        .build(theme::kit_ref(p))
        .key("field-wrap-rating")
        .min_w(0.)
}

fn lookup_diff_card(editor: &Editor, p: Palette, ready: bool) -> Option<El> {
    if editor.lookup_diff.is_empty() && editor.lookup_prev_cover.is_none() {
        return None;
    }
    let mut diff_panel = theme::inset_panel(p).key("lookup-diff-box").child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(title_sm("Downloaded metadata changes", p).grow(1.))
            .child(button("lookup-diff-dismiss", "Done", p, ready, |s, _| {
                if let Some(ed) = s.editor.as_mut() {
                    ed.lookup_diff.clear();
                    ed.lookup_prev_cover = None;
                    ed.lookup_downloaded_cover = None;
                }
            })),
    );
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
        diff_panel = diff_panel.child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(theme::switch_control(
                    format!("lookup-diff-toggle-{i}"),
                    label,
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
                        .min_w(0.)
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
        diff_panel = diff_panel.child(row().child(theme::switch_control(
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
    Some(diff_panel)
}

fn metadata_fields_card(editor: &Editor, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let mut fields = theme::page_card(p).w_full().min_w(0.).shrink_by(0.);
    if let Some(diff_box) = lookup_diff_card(editor, p, ready) {
        fields = fields.child(diff_box);
    }
    fields = fields
        .child(
            row()
                .key("meta-header-row")
                .w_full()
                .center_y()
                .gap(8.)
                .child(section("Bibliographic details", p).grow(1.))
                .child(button(
                    "swap-title-author",
                    "Swap title and author",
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
                .key("meta-title-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    labeled_field(editor, 0, p, ready, overlays)
                        .grow(3.)
                        .min_w(200.),
                )
                .child(
                    labeled_field(editor, 11, p, ready, overlays)
                        .grow(2.)
                        .min_w(240.),
                ),
        )
        .child(
            row()
                .key("meta-authors-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    labeled_field(editor, 1, p, ready, overlays)
                        .grow(3.)
                        .min_w(200.),
                )
                .child(
                    labeled_field(editor, 12, p, ready, overlays)
                        .grow(2.)
                        .min_w(240.),
                ),
        )
        .child(
            row()
                .key("meta-series-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    labeled_field(editor, 2, p, ready, overlays)
                        .grow(3.)
                        .min_w(200.),
                )
                .child(labeled_field(editor, 3, p, ready, overlays).w(128.)),
        )
        .child(
            row()
                .key("meta-publisher-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    labeled_field(editor, 5, p, ready, overlays)
                        .grow(3.)
                        .min_w(200.),
                )
                .child(
                    labeled_field(editor, 10, p, ready, overlays)
                        .grow(2.)
                        .min_w(240.),
                ),
        )
        .child(
            row()
                .key("meta-lang-id-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    labeled_field(editor, 7, p, ready, overlays)
                        .grow(2.)
                        .min_w(200.),
                )
                .child(
                    labeled_field(editor, 6, p, ready, overlays)
                        .grow(3.)
                        .min_w(200.),
                ),
        )
        .child(labeled_field(editor, 4, p, ready, overlays))
        .child(rating_picker(editor, p, ready))
        .child(
            Divider::horizontal()
                .build(kit)
                .opacity(0.5)
                .key("meta-desc-divider"),
        )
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

impl State {
    fn metadata_text_mut(&mut self, i: usize) -> &mut TextEdit {
        self.editor
            .as_mut()
            .map(|ed| &mut ed.fields[i])
            .unwrap_or(&mut self.scratch_edit)
    }

    fn custom_field_mut(&mut self, index: usize) -> Option<&mut CustomField> {
        self.editor.as_mut()?.custom.get_mut(index)
    }

    fn custom_text_mut(&mut self, index: usize) -> &mut TextEdit {
        self.editor
            .as_mut()
            .and_then(|ed| ed.custom.get_mut(index))
            .map(|row| &mut row.draft)
            .unwrap_or(&mut self.scratch_edit)
    }
}

fn custom_field_row(
    editor: &Editor,
    i: usize,
    cf: &CustomField,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let key = &cf.key;
    let name = &cf.name;
    let field_key = || format!("custom-{key}");
    let mut header = row()
        .w_full()
        .min_h(theme::ACTION_HEIGHT)
        .center_y()
        .gap(8.)
        .child(field_label(name, p).grow(1.).min_w(0.).truncate());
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
                        if let Some(row) = s.custom_field_mut(i) {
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
                        if let Some(row) = s.custom_field_mut(i) {
                            if let Some(df) = row.date.as_mut() {
                                df.close_picker();
                            }
                            row.draft = TextEdit::new("");
                            row.sync_typed_state();
                        }
                    },
                ));
            custom_date(cf, i, p, ready, overlays)
        }
        "bool" => {
            let sel = match cf.draft.text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => 1,
                "false" | "0" | "no" => 2,
                _ => 0,
            };
            row().child(segmented_control(
                field_key(),
                name.clone(),
                &["Unset", "Yes", "No"],
                sel,
                p,
                ready,
                move |s, idx, _| {
                    if let Some(row) = s.custom_field_mut(i) {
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
        "enumeration" => custom_choice(cf, i, p, ready, overlays),
        "rating" => {
            let raw = cf.draft.text.trim();
            let is_odd = |s: &str| {
                s.parse::<i64>()
                    .is_ok_and(|n| (1..=10).contains(&n) && n % 2 != 0)
            };
            if cf.allow_half_stars || is_odd(raw) || is_odd(cf.original.trim()) {
                let options = [
                    rune_kit::SelectOption::new("", "Off"),
                    rune_kit::SelectOption::new("1", "0.5 ★"),
                    rune_kit::SelectOption::new("2", "1 ★"),
                    rune_kit::SelectOption::new("3", "1.5 ★"),
                    rune_kit::SelectOption::new("4", "2 ★"),
                    rune_kit::SelectOption::new("5", "2.5 ★"),
                    rune_kit::SelectOption::new("6", "3 ★"),
                    rune_kit::SelectOption::new("7", "3.5 ★"),
                    rune_kit::SelectOption::new("8", "4 ★"),
                    rune_kit::SelectOption::new("9", "4.5 ★"),
                    rune_kit::SelectOption::new("10", "5 ★"),
                ];
                let current = if raw == "0" { "" } else { raw };
                theme::field_select(
                    theme::FieldSelectSpec {
                        key: field_key(),
                        label: name.clone(),
                        current: Some(current),
                        width: Some(140.),
                        disabled: !ready,
                        p,
                    },
                    options,
                    cf.select_state,
                    move |s: &mut State| {
                        s.editor
                            .as_mut()
                            .and_then(|ed| ed.custom.get_mut(i))
                            .map_or(&mut s.scratch_select, |row| &mut row.select_state)
                    },
                    move |s: &mut State, val: &str, _| {
                        if let Some(row) = s.custom_field_mut(i) {
                            row.draft = TextEdit::new(val);
                        }
                    },
                    overlays,
                )
            } else {
                let sel = raw
                    .parse::<f64>()
                    .ok()
                    .map(|n| ((n / 2.0).round() as usize).clamp(0, 5))
                    .unwrap_or(0);
                row().child(theme::rating_segmented(
                    field_key(),
                    name.clone(),
                    false,
                    sel,
                    p,
                    ready,
                    move |s, idx, _| {
                        if let Some(row) = s.custom_field_mut(i) {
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
        }
        "comments" => {
            theme::prose_field(&cf.draft, field_key(), name.clone(), p, ready, move |s| {
                s.custom_text_mut(i)
            })
        }
        "int" | "float" => custom_number(editor, cf, i, p, ready),
        _ => {
            supports_suggestions = true;
            if let Some(picker) = value_picker_combobox(editor, key, name, p, ready, overlays) {
                header = header.child(picker);
            }
            text_field(
                &cf.draft,
                field_key(),
                name.clone(),
                "",
                p,
                ready,
                move |s| s.custom_text_mut(i),
            )
        }
    };

    let custom_box = col()
        .key(format!("custom-wrap-{key}"))
        .w_full()
        .gap(4.)
        .child(header)
        .child(input);
    if supports_suggestions {
        with_suggestions(custom_box, editor, key, p, ready)
    } else {
        custom_box
    }
}

fn custom_date(cf: &CustomField, i: usize, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let field_key = format!("custom-{}", cf.key);
    let empty_date = DateFieldState::empty();
    let date_state = cf.date.as_ref().unwrap_or(&empty_date);
    theme::date_field(
        date_state,
        field_key,
        cf.name.clone(),
        ready,
        move |s: &mut State| {
            s.editor
                .as_mut()
                .and_then(|ed| ed.custom.get_mut(i))
                .and_then(|row| row.date.as_mut())
                .unwrap_or(&mut s.scratch_date)
        },
    )
    .on_change(move |s: &mut State, date: Option<rune_kit::DateValue>| {
        if let Some(row) = s.custom_field_mut(i) {
            row.draft = TextEdit::new(date.map(|d| d.to_string()).unwrap_or_default());
        }
    })
    .build(theme::kit_ref(p), overlays)
}

fn custom_choice(
    cf: &CustomField,
    i: usize,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let options = theme::enum_select_options(&cf.enum_values, &cf.draft.text, "None");
    theme::field_select(
        theme::FieldSelectSpec {
            key: format!("custom-{}", cf.key),
            label: cf.name.clone(),
            current: Some(cf.draft.text.as_str()),
            width: None,
            disabled: !ready,
            p,
        },
        options,
        cf.select_state,
        move |s: &mut State| {
            s.editor
                .as_mut()
                .and_then(|ed| ed.custom.get_mut(i))
                .map_or(&mut s.scratch_select, |row| &mut row.select_state)
        },
        move |s: &mut State, val: &str, _| {
            if let Some(row) = s.custom_field_mut(i) {
                row.draft = TextEdit::new(val);
            }
        },
        overlays,
    )
}

fn custom_number(editor: &Editor, cf: &CustomField, i: usize, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    let field_key = format!("custom-{}", cf.key);
    let is_int = cf.kind == "int";
    let is_series_index = cf.is_series_index;
    let empty_num = NumberFieldState::empty();
    let num_state = cf.number.as_ref().unwrap_or(&empty_num);
    let mut nf = NumberField::new(num_state)
        .label(cf.name.clone())
        .step(1.0)
        .stepper(true)
        .width(None)
        .caret_color(p.primary)
        .disabled(!ready)
        .on_edit(move |s: &mut State| {
            s.editor
                .as_mut()
                .and_then(|ed| ed.custom.get_mut(i))
                .and_then(|row| row.number.as_mut())
                .unwrap_or(&mut s.scratch_number)
        })
        .on_change(move |s: &mut State, val: Option<f64>| {
            if let Some(row) = s.custom_field_mut(i) {
                let txt = val
                    .map(|v| {
                        if is_int {
                            (v.round() as i64).to_string()
                        } else {
                            v.to_string()
                        }
                    })
                    .unwrap_or_else(|| {
                        row.number
                            .as_ref()
                            .map(|n| n.text().to_owned())
                            .unwrap_or_default()
                    });
                row.draft = TextEdit::new(txt);
                if let Some(num) = row.number.as_ref() {
                    row.number_synced = num.text().to_owned();
                }
            }
        });
    if is_int {
        nf = nf.integer();
    } else if is_series_index {
        let parent_empty = editor.custom_series_parent_empty(&cf.key);
        nf = nf.min(0.0).decimals(2).allow_empty(parent_empty);
    }
    nf.build(kit).key(field_key)
}

fn metadata_top_bar(s: &State, editor: &Editor, p: Palette, ready: bool) -> Toolbar {
    let title_preview = editor.fields[0].text.trim();
    let has_prev = s.adjacent_book_id(editor.book_id, -1).is_some();
    let has_next = s.adjacent_book_id(editor.book_id, 1).is_some();
    let mut bar = Toolbar::new().leading(
        row()
            .center_y()
            .gap(8.)
            .min_w(0.)
            .shrink()
            .child(headline("Edit metadata", p))
            .child(
                theme::title_sm(title_preview, p)
                    .key("metadata-title")
                    .min_w(0.)
                    .shrink()
                    .truncate(),
            ),
    );
    if has_prev || has_next {
        bar = bar.trailing(
            row()
                .key("metadata-prev-next")
                .gap(8.)
                .center_y()
                .child(button(
                    "edit-prev-book",
                    "Previous",
                    p,
                    ready && has_prev,
                    |s, _| s.step_edit(-1),
                ))
                .child(button(
                    "edit-next-book",
                    "Next",
                    p,
                    ready && has_next,
                    |s, _| s.step_edit(1),
                )),
        );
    }
    if editor.is_dirty() {
        bar = bar.trailing(button("revert-metadata", "Revert", p, ready, |s, _| {
            let was_confirming = s.editor.as_ref().is_some_and(|ed| ed.confirm_discard);
            if was_confirming {
                s.clear_pending_calibre_urls();
            }
            if let Some(ed) = s.editor.as_mut() {
                ed.revert_draft(s.images.as_ref());
            }
            s.set_info("Reverted unsaved changes.");
        }));
    }
    bar.trailing(button("cancel", "Cancel", p, ready, |s, _| {
        s.cancel_metadata()
    }))
    .trailing(filled_button("save", "Save changes", p, ready, |s, _| {
        s.save_metadata()
    }))
}

pub(crate) fn view(
    s: &State,
    editor: &Editor,
    insets: rune::ChromeInsets,
    p: Palette,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let fields = metadata_fields_card(editor, p, ready, overlays);
    let art = cover_art::card_view(editor, p, ready);
    let bar = metadata_top_bar(s, editor, p, ready);

    let mut root = col()
        .key("screen-metadata")
        .w_full()
        .h_full()
        .fill(p.surface)
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.has_open_popup_menu() {
                return false;
            }
            if crate::ui::is_plain_cmd(k, 's') {
                s.save_metadata();
                return true;
            }
            if crate::ui::is_plain_escape(k) {
                if s.editor.as_ref().is_some_and(Editor::has_open_popover) {
                    return false;
                }
                if let Some(editor) = &mut s.editor
                    && editor.confirm_discard
                {
                    editor.confirm_discard = false;
                    s.clear_pending_calibre_urls();
                } else {
                    s.cancel_metadata();
                }
                true
            } else {
                false
            }
        })
        .child(theme::top_bar_toolbar(bar, insets, p));
    if editor.confirm_discard {
        root = root.child(
            row()
                .key("metadata-confirm-discard")
                .w_full()
                .px(16.)
                .pt(12.)
                .child(
                    Callout::danger()
                        .title("Discard unsaved changes?")
                        .description("Your changes to this book’s metadata and cover will be lost.")
                        .description_color(p.on_error_container)
                        .wrap_anywhere()
                        .action(button(
                            "metadata-discard-no",
                            "Keep editing",
                            p,
                            ready,
                            |s, _| {
                                if let Some(ed) = s.editor.as_mut() {
                                    ed.confirm_discard = false;
                                }
                                s.clear_pending_calibre_urls();
                            },
                        ))
                        .action(danger_button(
                            "metadata-discard-yes",
                            "Discard changes",
                            p,
                            ready,
                            true,
                            |s, _| s.discard_metadata(),
                        ))
                        .build(kit),
                ),
        );
    }
    root = root.child(
        row()
            .key("metadata-body")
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
    if let Some(footer) = crate::ui::status_banner_footer(s, "metadata-status", 16., p) {
        root = root.child(footer);
    }
    root
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod metadata_tests;
