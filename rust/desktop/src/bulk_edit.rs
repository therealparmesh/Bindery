//! Bulk metadata editor (Basic metadata, Custom columns, and Search & replace with live preview).
use crate::{
    State, Update,
    metadata::{apply_completion_value, apply_completion_value_with_sep, completion_suggestions},
    theme::{self, Palette},
    ui::{
        BadgeTone, badge, button, field_label, filled_button, heading, muted, section,
        segmented_control, segmented_tabs, text_field, title_sm, tonal_button,
    },
};
use bindery_catalogue::bulk::{self, BulkEdit, CoverAction, ReplaceMode, SearchReplace, TitleCase};
use rune::{El, TextEdit, col, row};
use rune_kit::{
    Collapsible, DateFieldState, Dialog, Divider, Field, NumberField, NumberFieldState,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BulkTab {
    #[default]
    Basic,
    Custom,
    SearchReplace,
}

pub(crate) struct BulkState {
    pub(crate) tab: BulkTab,
    pub(crate) authors: TextEdit,
    pub(crate) author_sort: TextEdit,
    pub(crate) auto_author_sort: bool,
    pub(crate) auto_title_sort: bool,
    pub(crate) publisher: TextEdit,
    pub(crate) clear_publisher: bool,
    pub(crate) series: TextEdit,
    pub(crate) clear_series: bool,
    pub(crate) auto_number_series: bool,
    pub(crate) series_start: NumberFieldState,
    pub(crate) series_step: NumberFieldState,
    pub(crate) rating: Option<u8>,
    pub(crate) languages: TextEdit,
    pub(crate) clear_languages: bool,
    pub(crate) pubdate_field: DateFieldState,
    pub(crate) clear_pubdate: bool,
    pub(crate) clear_comments: bool,
    pub(crate) add_tags: TextEdit,
    pub(crate) remove_tags: TextEdit,
    pub(crate) clear_tags: bool,
    pub(crate) clear_fields_open: bool,
    pub(crate) swap_title_author: bool,
    pub(crate) title_case: Option<TitleCase>,
    pub(crate) case_select: rune_kit::SelectState,
    pub(crate) cover: Option<CoverAction>,
    pub(crate) cover_select: rune_kit::SelectState,
    pub(crate) custom_values: BTreeMap<String, TextEdit>,
    pub(crate) custom_dates: BTreeMap<String, DateFieldState>,
    pub(crate) custom_selects: BTreeMap<String, rune_kit::SelectState>,
    pub(crate) custom_clears: BTreeSet<String>,
    pub(crate) pick_combos: BTreeMap<String, rune_kit::ComboboxState>,
    pub(crate) focused_field: Option<String>,
    // Search & replace
    pub(crate) sr_field: String,
    pub(crate) sr_field_combo: rune_kit::ComboboxState,
    pub(crate) sr_dest: Option<String>,
    pub(crate) sr_dest_combo: rune_kit::ComboboxState,
    pub(crate) sr_mode: ReplaceMode,
    pub(crate) sr_search: TextEdit,
    pub(crate) sr_replace: TextEdit,
    pub(crate) sr_regex: bool,
    pub(crate) sr_case_sensitive: bool,
    pub(crate) sr_preview: Vec<(i64, String, String)>,
    pub(crate) confirm: Option<(Vec<i64>, BulkEdit, Vec<String>)>,
}

impl Default for BulkState {
    fn default() -> Self {
        Self {
            tab: BulkTab::Basic,
            authors: TextEdit::new(""),
            author_sort: TextEdit::new(""),
            auto_author_sort: false,
            auto_title_sort: false,
            publisher: TextEdit::new(""),
            clear_publisher: false,
            series: TextEdit::new(""),
            clear_series: false,
            auto_number_series: false,
            series_start: NumberFieldState::new(Some(1.0)),
            series_step: NumberFieldState::new(Some(1.0)),
            rating: None,
            languages: TextEdit::new(""),
            clear_languages: false,
            pubdate_field: DateFieldState::empty(),
            clear_pubdate: false,
            clear_comments: false,
            add_tags: TextEdit::new(""),
            remove_tags: TextEdit::new(""),
            clear_tags: false,
            clear_fields_open: false,
            swap_title_author: false,
            title_case: None,
            case_select: rune_kit::SelectState::new(),
            cover: None,
            cover_select: rune_kit::SelectState::new(),
            custom_values: BTreeMap::new(),
            custom_dates: BTreeMap::new(),
            custom_selects: BTreeMap::new(),
            custom_clears: BTreeSet::new(),
            pick_combos: BTreeMap::new(),
            focused_field: None,
            sr_field: "title".into(),
            sr_field_combo: rune_kit::ComboboxState::default(),
            sr_dest: None,
            sr_dest_combo: rune_kit::ComboboxState::default(),
            sr_mode: ReplaceMode::Replace,
            sr_search: TextEdit::new(""),
            sr_replace: TextEdit::new(""),
            sr_regex: false,
            sr_case_sensitive: false,
            sr_preview: Vec::new(),
            confirm: None,
        }
    }
}

impl BulkState {
    pub(crate) fn has_open_popover(&self) -> bool {
        if self.confirm.is_some() {
            return true;
        }
        match self.tab {
            BulkTab::Basic => {
                self.case_select.is_open()
                    || self.cover_select.is_open()
                    || (!self.clear_pubdate && self.pubdate_field.is_picker_open())
                    || self.pick_combos.iter().any(|(k, c)| {
                        let cleared = match k.as_str() {
                            "publisher" => self.clear_publisher,
                            "series" => self.clear_series,
                            "languages" => self.clear_languages,
                            "remove_tags" => self.clear_tags,
                            _ => false,
                        };
                        !cleared && c.is_open()
                    })
            }
            BulkTab::Custom => {
                self.custom_dates
                    .iter()
                    .any(|(k, d)| !self.custom_clears.contains(k) && d.is_picker_open())
                    || self
                        .custom_selects
                        .iter()
                        .any(|(k, sel)| !self.custom_clears.contains(k) && sel.is_open())
            }
            BulkTab::SearchReplace => self.sr_field_combo.is_open() || self.sr_dest_combo.is_open(),
        }
    }

    pub(crate) fn close_field_picker(&mut self, key: &str) {
        if let Some(combo) = self.pick_combos.get_mut(key) {
            combo.close();
        }
        if self.focused_field.as_deref() == Some(key) {
            self.focused_field = None;
        }
    }

    pub(crate) fn close_popovers(&mut self) {
        self.focused_field = None;
        self.case_select.close();
        self.cover_select.close();
        self.pubdate_field.close_picker();
        self.sr_field_combo.close();
        self.sr_dest_combo.close();
        for combo in self.pick_combos.values_mut() {
            combo.close();
        }
        for date in self.custom_dates.values_mut() {
            date.close_picker();
        }
        for sel in self.custom_selects.values_mut() {
            sel.close();
        }
    }

    pub(crate) fn reset_fields(&mut self) {
        let tab = self.tab;
        *self = Self::default();
        self.tab = tab;
    }

    pub(crate) fn sync_custom_columns(
        &mut self,
        cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) {
        for c in cols {
            if c.editable {
                self.custom_values
                    .entry(c.key.clone())
                    .or_insert_with(|| TextEdit::new(""));
                if c.kind == "datetime" {
                    let parsed = self
                        .custom_values
                        .get(&c.key)
                        .and_then(|te| theme::parse_date_value(&te.text));
                    self.custom_dates
                        .entry(c.key.clone())
                        .or_insert_with(|| DateFieldState::new(parsed));
                } else if c.kind == "enumeration" {
                    self.custom_selects.entry(c.key.clone()).or_default();
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn build_spec(&self) -> (BulkEdit, Vec<String>) {
        self.build_spec_with_columns(&[])
    }

    pub(crate) fn build_spec_with_columns(
        &self,
        custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) -> (BulkEdit, Vec<String>) {
        let mut spec = BulkEdit::default();
        let mut summary = Vec::new();
        let non_empty = |te: &TextEdit| {
            let t = te.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        if let Some(v) = non_empty(&self.authors) {
            summary.push(format!("Set authors to {v}"));
            spec.authors = Some(v);
        }
        if self.auto_author_sort {
            summary.push("Auto-set author sort".into());
            spec.auto_author_sort = true;
        } else if let Some(v) = non_empty(&self.author_sort) {
            summary.push(format!("Set author sort to {v}"));
            spec.author_sort = Some(v);
        }
        if self.auto_title_sort {
            summary.push("Auto-set title sort".into());
            spec.auto_title_sort = true;
        }
        if self.clear_publisher {
            summary.push("Clear publisher".into());
            spec.clear_publisher = true;
        } else if let Some(v) = non_empty(&self.publisher) {
            summary.push(format!("Set publisher to {v}"));
            spec.publisher = Some(v);
        }
        if self.clear_series {
            summary.push("Clear series".into());
            spec.clear_series = true;
        } else if let Some(v) = non_empty(&self.series) {
            if self.auto_number_series {
                let start = self
                    .series_start
                    .text()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or(1.0);
                let step = self
                    .series_step
                    .text()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or(1.0);
                summary.push(format!(
                    "Set series to {v} (numbered from {start}, step {step})"
                ));
                spec.series_start = Some(start);
                spec.series_step = Some(step);
            } else {
                summary.push(format!("Set series to {v}"));
            }
            spec.series = Some(v);
            spec.auto_number_series = self.auto_number_series;
        }
        if let Some(r) = self.rating {
            summary.push(if r == 0 {
                "Clear rating".into()
            } else {
                format!("Set rating to {r}★")
            });
            spec.rating = Some(r.to_string());
        }
        if self.clear_languages {
            summary.push("Clear languages".into());
            spec.clear_languages = true;
        } else if let Some(v) = non_empty(&self.languages) {
            summary.push(format!("Set languages to {v}"));
            spec.languages = Some(v);
        }
        if self.clear_pubdate {
            summary.push("Clear publication date".into());
            spec.clear_pubdate = true;
        } else if let Some(d) = self.pubdate_field.value() {
            let v = d.to_string();
            summary.push(format!("Set publication date to {v}"));
            spec.pubdate = Some(v);
        }
        if self.clear_comments {
            summary.push("Clear description".into());
            spec.clear_comments = true;
        }
        if self.clear_tags {
            summary.push("Clear existing tags".into());
            spec.clear_tags = true;
        }
        let split_csv = |te: &TextEdit| -> Vec<String> {
            te.text
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        spec.add_tags = split_csv(&self.add_tags);
        if !spec.add_tags.is_empty() {
            summary.push(format!("Add tags: {}", spec.add_tags.join(", ")));
        }
        if !self.clear_tags {
            spec.remove_tags = split_csv(&self.remove_tags);
            if !spec.remove_tags.is_empty() {
                summary.push(format!("Remove tags: {}", spec.remove_tags.join(", ")));
            }
        }
        if self.swap_title_author {
            summary.push("Swap title and author".into());
            spec.swap_title_author = true;
        }
        if let Some(tc) = self.title_case {
            let label = match tc {
                TitleCase::Title => "Title Case",
                TitleCase::Sentence => "Sentence case",
                TitleCase::Upper => "UPPERCASE",
                TitleCase::Lower => "lowercase",
            };
            summary.push(format!("Change title case to {label}"));
            spec.title_case = Some(tc);
        }
        if let Some(cover) = self.cover {
            summary.push(match cover {
                CoverAction::Remove => "Remove covers".into(),
                CoverAction::Generate => "Generate covers".into(),
                CoverAction::FromEbook => "Extract covers from ebooks".into(),
                CoverAction::Trim => "Trim cover borders".into(),
            });
            spec.cover = Some(cover);
        }
        for key in &self.custom_clears {
            let label = bulk_field_display_name(key, custom_cols);
            summary.push(format!("Clear {label}"));
            spec.custom.insert(key.clone(), String::new());
        }
        for (key, te) in &self.custom_values {
            if self.custom_clears.contains(key) {
                continue;
            }
            if let Some(val) = non_empty(te) {
                let label = bulk_field_display_name(key, custom_cols);
                let is_rating = custom_cols
                    .iter()
                    .find(|c| c.key == *key)
                    .is_some_and(|c| c.kind == "rating");
                if is_rating {
                    match val.parse::<u8>() {
                        Ok(0) => summary.push(format!("Clear {label}")),
                        Ok(n @ 1..=10) if n % 2 == 0 => {
                            summary.push(format!("Set {label} to {}★", n / 2));
                        }
                        Ok(n @ 1..=10) => {
                            summary.push(format!("Set {label} to {:.1}★", f64::from(n) / 2.0));
                        }
                        _ => summary.push(format!("Set {label} to “{val}”")),
                    }
                } else {
                    summary.push(format!("Set {label} to “{val}”"));
                }
                spec.custom.insert(key.clone(), val);
            }
        }
        if !self.sr_search.text.is_empty() {
            let sr = SearchReplace {
                field: self.sr_field.clone(),
                destination: self.sr_dest.clone(),
                mode: self.sr_mode,
                search: self.sr_search.text.clone(),
                replace: self.sr_replace.text.clone(),
                regex: self.sr_regex,
                case_sensitive: self.sr_case_sensitive,
            };
            let source_label = bulk_field_display_name(&sr.field, custom_cols);
            let target = sr.destination.as_deref().unwrap_or(&sr.field);
            if target == sr.field {
                summary.push(format!(
                    "Replace “{}” with “{}” in {source_label}",
                    sr.search, sr.replace
                ));
            } else {
                let target_label = bulk_field_display_name(target, custom_cols);
                summary.push(format!(
                    "Replace “{}” with “{}” from {source_label} into {target_label}",
                    sr.search, sr.replace
                ));
            }
            spec.search_replace = Some(sr);
        }
        (spec, summary)
    }
}

const SR_BUILTIN_FIELDS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("title_sort", "Title sort"),
    ("authors", "Authors"),
    ("author_sort", "Author sort"),
    ("series", "Series"),
    ("publisher", "Publisher"),
    ("tags", "Tags"),
    ("identifiers", "Identifiers"),
    ("comments", "Description"),
];

fn bulk_field_display_name(
    key: &str,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
) -> String {
    if let Some((_, label)) = SR_BUILTIN_FIELDS.iter().find(|(k, _)| *k == key) {
        return (*label).to_owned();
    }
    custom_cols
        .iter()
        .find(|c| c.key == key)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| key.trim_start_matches('#').to_owned())
}

impl State {
    pub(crate) fn matches_scope_label(&self) -> String {
        let count = self.matches.len();
        let on_device = self.on_device_only && self.devices.is_connected();
        let has_search_or_tags = !self.query.text.trim().is_empty() || !self.tag_filters.is_empty();
        if let Some(vl) = &self.active_virtual_library {
            format!("Virtual library “{vl}” ({count})")
        } else if !has_search_or_tags {
            if on_device {
                format!("On device ({count})")
            } else {
                format!("Entire library ({count})")
            }
        } else {
            format!("Current search ({count})")
        }
    }

    pub(crate) fn bulk_target_ids(&self) -> (Vec<i64>, String) {
        let Some(lib) = &self.library else {
            return (Vec::new(), "No library open".into());
        };
        if !self.selected_books.is_empty() {
            let ids: Vec<i64> = lib
                .books
                .iter()
                .filter(|b| self.selected_books.contains(&b.id))
                .map(|b| b.id)
                .collect();
            let label = format!("Selected books ({})", ids.len());
            return (ids, label);
        }
        let ids: Vec<i64> = self.matches.iter().map(|&i| lib.books[i].id).collect();
        (ids, self.matches_scope_label())
    }

    pub(crate) fn open_bulk_editor(&mut self) {
        self.open_tools();
        if let Some(lib) = &self.library {
            self.tools.bulk.sync_custom_columns(&lib.custom_columns);
        }
        self.tools.open_bulk_tab();
    }

    pub(crate) fn preview_bulk_sr(&mut self) {
        let Some(root) = self.root() else { return };
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.set_error("Select or filter at least one book to preview changes.");
            return;
        }
        let sr = SearchReplace {
            field: self.tools.bulk.sr_field.clone(),
            destination: self.tools.bulk.sr_dest.clone(),
            mode: self.tools.bulk.sr_mode,
            search: self.tools.bulk.sr_search.text.clone(),
            replace: self.tools.bulk.sr_replace.text.clone(),
            regex: self.tools.bulk.sr_regex,
            case_sensitive: self.tools.bulk.sr_case_sensitive,
        };
        self.run("Previewing search & replace…", move || {
            let rows =
                bulk::preview_search_replace(&root, &ids, &sr, 6).map_err(|e| e.to_string())?;
            Ok(Update::BulkSrPreview(rows))
        });
    }

    pub(crate) fn preview_bulk_edit(&mut self) {
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.set_error("Select or filter at least one book before reviewing changes.");
            return;
        }
        let custom_cols = self
            .library
            .as_ref()
            .map_or(&[][..], |l| l.custom_columns.as_slice());
        let (spec, summary) = self.tools.bulk.build_spec_with_columns(custom_cols);
        if summary.is_empty() {
            self.set_error("Enter at least one change before reviewing.");
            return;
        }
        self.tools.bulk.confirm = Some((ids, spec, summary));
        self.clear_message();
    }

    pub(crate) fn apply_bulk_edit(&mut self) {
        if self.busy {
            return;
        }
        let (Some(root), Some((ids, spec, _))) = (self.root(), self.tools.bulk.confirm.take())
        else {
            return;
        };
        self.run("Applying bulk metadata changes…", move || {
            let report = bulk::apply(&root, &ids, &spec).map_err(|e| e.to_string())?;
            let (msg, level) = if report.errors.is_empty() {
                let level = if report.updated == 0 {
                    theme::StatusLevel::Info
                } else {
                    theme::StatusLevel::Success
                };
                (
                    format!(
                        "Updated {}.",
                        theme::plural(report.updated, "book", "books")
                    ),
                    level,
                )
            } else {
                (
                    format!(
                        "Updated {} with {}: {}.",
                        theme::plural(report.updated, "book", "books"),
                        theme::plural(report.errors.len(), "error", "errors"),
                        report.errors.join("; ")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}

struct PickerField<'a> {
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &'a TextEdit,
    enabled: bool,
    accessor: fn(&mut State) -> &mut TextEdit,
}

fn bulk_field_with_picker(
    s: &State,
    field: PickerField<'_>,
    p: Palette,
    overlays: &mut Vec<El>,
) -> El {
    let PickerField {
        key,
        label,
        placeholder,
        edit,
        enabled,
        accessor,
    } = field;
    let ready = !s.busy && enabled;
    let kit = theme::kit_ref(p);
    let completion_key = if key == "add_tags" || key == "remove_tags" {
        "tags"
    } else {
        key
    };
    let multi = matches!(completion_key, "authors" | "tags" | "languages");
    let values = s.completion_values(completion_key);
    let focused = ready && s.tools.bulk.focused_field.as_deref() == Some(key);

    let mut hdr = row()
        .w_full()
        .min_h(theme::ACTION_HEIGHT)
        .center_y()
        .gap(8.)
        .child(field_label(label, p).grow(1.).min_w(0.).truncate());
    if !values.is_empty() {
        let options: Vec<rune_kit::ComboboxOption> = values
            .iter()
            .map(|v| rune_kit::ComboboxOption::new(v.clone(), v.clone()))
            .collect();
        let default_combo = rune_kit::ComboboxState::default();
        let combo_state = if ready {
            s.tools.bulk.pick_combos.get(key).unwrap_or(&default_combo)
        } else {
            &default_combo
        };
        let trigger = rune_kit::Button::new("Pick…")
            .variant(rune_kit::ButtonVariant::Outline)
            .control_size(rune_kit::ControlSize::Large)
            .disabled(!ready)
            .build(kit)
            .key(format!("bulk-pick-toggle-{key}"));
        let picker = rune_kit::Combobox::new(
            format!("bulk-combo-{key}"),
            combo_state,
            &options,
            move |s: &mut State| s.tools.bulk.pick_combos.entry(key.to_owned()).or_default(),
        )
        .label(format!("Pick {label}"))
        .search_placeholder(format!("Filter {label}…"))
        .width(240.)
        .trigger(trigger)
        .disabled(!ready)
        .on_choose(move |s: &mut State, picked: &str, _| {
            let current = accessor(s).text.clone();
            let updated = apply_completion_value(completion_key, &current, picked, false);
            *accessor(s) = TextEdit::new(updated);
            if !multi && s.tools.bulk.focused_field.as_deref() == Some(key) {
                s.tools.bulk.focused_field = None;
            }
        })
        .build(kit, overlays);
        hdr = hdr.child(picker);
    }

    let mut box_col = col()
        .key(format!("bulk-field-{key}"))
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(hdr)
        .child(text_field(
            edit,
            format!("bulk-input-{key}"),
            label,
            placeholder,
            p,
            ready,
            accessor,
        ))
        .on_focus_within_change(move |s: &mut State, within, _| {
            if within {
                s.tools.bulk.focused_field = Some(key.to_owned());
            } else if s.tools.bulk.focused_field.as_deref() == Some(key) {
                s.tools.bulk.focused_field = None;
            }
        });

    if focused && !values.is_empty() {
        let ranked = completion_suggestions(completion_key, &edit.text, &values, false, 8);
        if !ranked.is_empty() {
            let mut chips = row().w_full().gap(8.).flex_wrap();
            for (i, val) in ranked.into_iter().enumerate() {
                let picked = val.clone();
                chips = chips.child(
                    crate::theme::value_button(&val)
                        .variant(rune_kit::ButtonVariant::Outline)
                        .disabled(!ready)
                        .on_press(move |s: &mut State| {
                            let current = accessor(s).text.clone();
                            let updated =
                                apply_completion_value(completion_key, &current, &picked, false);
                            *accessor(s) = TextEdit::new(updated);
                            if !multi && s.tools.bulk.focused_field.as_deref() == Some(key) {
                                s.tools.bulk.focused_field = None;
                            }
                        })
                        .build(theme::kit_ref(p))
                        .max_w_full()
                        .key(format!("bulk-pick-{key}-{i}")),
                );
            }
            box_col = box_col.child(
                theme::inset_panel(p)
                    .key(format!("bulk-tray-{key}"))
                    .padding(8.)
                    .child(chips),
            );
        }
    }
    box_col
}

fn basic_tab_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;

    let rating_selected = match bulk.rating {
        None => 0,
        Some(0) => 1,
        Some(star) => usize::from(star).clamp(1, 5) + 1,
    };
    let rating_row = row().child(segmented_control(
        "bulk-rating",
        "Bulk rating",
        &["Keep", "Clear", "1 ★", "2 ★", "3 ★", "4 ★", "5 ★"],
        rating_selected,
        p,
        ready,
        |s, idx, _| {
            s.tools.bulk.rating = match idx {
                0 => None,
                1 => Some(0),
                n => Some((n - 1) as u8),
            };
        },
    ));

    let case_options = [
        rune_kit::SelectOption::new("keep", "Keep case"),
        rune_kit::SelectOption::new("title", "Title Case"),
        rune_kit::SelectOption::new("sentence", "Sentence case"),
        rune_kit::SelectOption::new("upper", "UPPERCASE"),
        rune_kit::SelectOption::new("lower", "lowercase"),
    ];
    let case_current = match bulk.title_case {
        None => "keep",
        Some(TitleCase::Title) => "title",
        Some(TitleCase::Sentence) => "sentence",
        Some(TitleCase::Upper) => "upper",
        Some(TitleCase::Lower) => "lower",
    };
    let case_row = row().child(
        rune_kit::Select::options("bulk-case", case_options)
            .label("Change title case")
            .current(Some(case_current))
            .appearance(rune_kit::SelectAppearance::Field)
            .control_size(rune_kit::ControlSize::Large)
            .width(200.)
            .open_state(&bulk.case_select, |s: &mut State| {
                &mut s.tools.bulk.case_select
            })
            .disabled(!ready)
            .on_choose(|s: &mut State, picked: &str, _| {
                s.tools.bulk.title_case = match picked {
                    "title" => Some(TitleCase::Title),
                    "sentence" => Some(TitleCase::Sentence),
                    "upper" => Some(TitleCase::Upper),
                    "lower" => Some(TitleCase::Lower),
                    _ => None,
                };
            })
            .build(kit, overlays),
    );

    let cover_options = [
        rune_kit::SelectOption::new("keep", "Keep covers"),
        rune_kit::SelectOption::new("generate", "Generate covers"),
        rune_kit::SelectOption::new("extract", "Extract from ebook"),
        rune_kit::SelectOption::new("trim", "Trim borders"),
        rune_kit::SelectOption::new("remove", "Remove covers"),
    ];
    let cover_current = match bulk.cover {
        None => "keep",
        Some(CoverAction::Generate) => "generate",
        Some(CoverAction::FromEbook) => "extract",
        Some(CoverAction::Trim) => "trim",
        Some(CoverAction::Remove) => "remove",
    };
    let cover_row = row().child(
        rune_kit::Select::options("bulk-cover", cover_options)
            .label("Cover action")
            .current(Some(cover_current))
            .appearance(rune_kit::SelectAppearance::Field)
            .control_size(rune_kit::ControlSize::Large)
            .width(200.)
            .open_state(&bulk.cover_select, |s: &mut State| {
                &mut s.tools.bulk.cover_select
            })
            .disabled(!ready)
            .on_choose(|s: &mut State, picked: &str, _| {
                s.tools.bulk.cover = match picked {
                    "generate" => Some(CoverAction::Generate),
                    "extract" => Some(CoverAction::FromEbook),
                    "trim" => Some(CoverAction::Trim),
                    "remove" => Some(CoverAction::Remove),
                    _ => None,
                };
            })
            .build(kit, overlays),
    );

    let pubdate_picker = theme::date_field(
        &bulk.pubdate_field,
        "bulk-input-pubdate",
        "Publication date",
        ready && !bulk.clear_pubdate,
        |s: &mut State| &mut s.tools.bulk.pubdate_field,
    )
    .build(kit, overlays);
    let paired_field = |label: &str, control: El| {
        col()
            .w_full()
            .min_w(0.)
            .gap(4.)
            .child(
                row()
                    .w_full()
                    .min_h(theme::ACTION_HEIGHT)
                    .center_y()
                    .child(field_label(label, p)),
            )
            .child(control)
            .grow(1.)
    };
    let pubdate_col = paired_field("Publication date", pubdate_picker);

    let mut tab_body = col()
        .key("bulk-tab-basic")
        .w_full()
        .gap(12.)
        .child(muted(
            "Only fields you fill in or toggle will be updated. Separate tags with commas.",
            p,
        ))
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "authors",
                            label: "Authors (separate with &)",
                            placeholder: "Leave blank to keep existing",
                            edit: &bulk.authors,
                            enabled: true,
                            accessor: |s| &mut s.tools.bulk.authors,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                )
                .child(paired_field(
                    "Author sort",
                    text_field(
                        &bulk.author_sort,
                        "bulk-input-author-sort",
                        "Author sort",
                        "Leave blank to keep",
                        p,
                        ready && !bulk.auto_author_sort,
                        |s| &mut s.tools.bulk.author_sort,
                    ),
                )),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "publisher",
                            label: "Publisher",
                            placeholder: "Pick or enter publisher",
                            edit: &bulk.publisher,
                            enabled: !bulk.clear_publisher,
                            accessor: |s| &mut s.tools.bulk.publisher,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                )
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "series",
                            label: "Series",
                            placeholder: "Pick or enter series",
                            edit: &bulk.series,
                            enabled: !bulk.clear_series,
                            accessor: |s| &mut s.tools.bulk.series,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(theme::switch_control(
                    "bulk-autonumber-series",
                    "Auto-number series",
                    bulk.auto_number_series,
                    p,
                    ready && !bulk.clear_series && !bulk.series.text.trim().is_empty(),
                    |s| s.tools.bulk.auto_number_series = !s.tools.bulk.auto_number_series,
                ))
                .child(theme::switch_control(
                    "bulk-auto-author-sort",
                    "Auto-set author sort",
                    bulk.auto_author_sort,
                    p,
                    ready,
                    |s| s.tools.bulk.auto_author_sort = !s.tools.bulk.auto_author_sort,
                ))
                .child(theme::switch_control(
                    "bulk-auto-title-sort",
                    "Auto-set title sort",
                    bulk.auto_title_sort,
                    p,
                    ready,
                    |s| s.tools.bulk.auto_title_sort = !s.tools.bulk.auto_title_sort,
                ))
                .child(theme::switch_control(
                    "bulk-swap-title-author",
                    "Swap title & author",
                    bulk.swap_title_author,
                    p,
                    ready,
                    |s| s.tools.bulk.swap_title_author = !s.tools.bulk.swap_title_author,
                )),
        );
    if bulk.auto_number_series && !bulk.clear_series && !bulk.series.text.trim().is_empty() {
        tab_body = tab_body.child(
            row()
                .key("bulk-series-numbering-row")
                .w_full()
                .gap(12.)
                .child(
                    Field::new()
                        .label("Start numbering at")
                        .control(
                            NumberField::new(&bulk.series_start)
                                .label("Start numbering at")
                                .placeholder("1")
                                .min(0.0)
                                .allow_empty(false)
                                .step(1.0)
                                .stepper(true)
                                .width(None)
                                .caret_color(p.primary)
                                .disabled(!ready)
                                .on_edit(|s: &mut State| &mut s.tools.bulk.series_start)
                                .build(kit)
                                .key("bulk-series-start"),
                        )
                        .build(kit)
                        .grow(1.)
                        .min_w(0.),
                )
                .child(
                    Field::new()
                        .label("Increment by")
                        .control(
                            NumberField::new(&bulk.series_step)
                                .label("Increment by")
                                .placeholder("1")
                                .min(0.0)
                                .allow_empty(false)
                                .step(1.0)
                                .stepper(true)
                                .width(None)
                                .caret_color(p.primary)
                                .disabled(!ready)
                                .on_edit(|s: &mut State| &mut s.tools.bulk.series_step)
                                .build(kit)
                                .key("bulk-series-step"),
                        )
                        .build(kit)
                        .grow(1.)
                        .min_w(0.),
                ),
        );
    }
    tab_body
        .child(
            row()
                .key("bulk-tags-row")
                .w_full()
                .gap(12.)
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "add_tags",
                            label: "Add tags",
                            placeholder: "Favorites, Read",
                            edit: &bulk.add_tags,
                            enabled: true,
                            accessor: |s| &mut s.tools.bulk.add_tags,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                )
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "remove_tags",
                            label: "Remove tags",
                            placeholder: "Draft, Unread",
                            edit: &bulk.remove_tags,
                            enabled: !bulk.clear_tags,
                            accessor: |s| &mut s.tools.bulk.remove_tags,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                ),
        )
        .child(
            row()
                .key("bulk-lang-pubdate-row")
                .w_full()
                .gap(12.)
                .child(
                    bulk_field_with_picker(
                        s,
                        PickerField {
                            key: "languages",
                            label: "Languages",
                            placeholder: "e.g. eng, fra",
                            edit: &bulk.languages,
                            enabled: !bulk.clear_languages,
                            accessor: |s| &mut s.tools.bulk.languages,
                        },
                        p,
                        overlays,
                    )
                    .grow(1.),
                )
                .child(pubdate_col),
        )
        .child({
            let clear_count = [
                bulk.clear_series,
                bulk.clear_publisher,
                bulk.clear_tags,
                bulk.clear_languages,
                bulk.clear_pubdate,
                bulk.clear_comments,
            ]
            .into_iter()
            .filter(|&c| c)
            .count();
            let clear_label = if clear_count > 0 {
                format!("Clear existing fields ({clear_count})")
            } else {
                "Clear existing fields".to_owned()
            };
            let clear_drawer = theme::inset_panel(p).child(
                row()
                    .w_full()
                    .gap(12.)
                    .flex_wrap()
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_series)
                            .label("Clear series")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_series = !s.tools.bulk.clear_series;
                                if s.tools.bulk.clear_series {
                                    s.tools.bulk.close_field_picker("series");
                                }
                            })
                            .build(kit)
                            .key("bulk-clear-series"),
                    )
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_publisher)
                            .label("Clear publisher")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_publisher = !s.tools.bulk.clear_publisher;
                                if s.tools.bulk.clear_publisher {
                                    s.tools.bulk.close_field_picker("publisher");
                                }
                            })
                            .build(kit)
                            .key("bulk-clear-publisher"),
                    )
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_tags)
                            .label("Clear tags")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_tags = !s.tools.bulk.clear_tags;
                                if s.tools.bulk.clear_tags {
                                    s.tools.bulk.close_field_picker("remove_tags");
                                }
                            })
                            .build(kit)
                            .key("bulk-clear-tags"),
                    )
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_languages)
                            .label("Clear languages")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_languages = !s.tools.bulk.clear_languages;
                                if s.tools.bulk.clear_languages {
                                    s.tools.bulk.close_field_picker("languages");
                                }
                            })
                            .build(kit)
                            .key("bulk-clear-languages"),
                    )
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_pubdate)
                            .label("Clear publication date")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_pubdate = !s.tools.bulk.clear_pubdate;
                                if s.tools.bulk.clear_pubdate {
                                    s.tools.bulk.pubdate_field.close_picker();
                                }
                            })
                            .build(kit)
                            .key("bulk-clear-pubdate"),
                    )
                    .child(
                        rune_kit::Checkbox::new(bulk.clear_comments)
                            .label("Clear description")
                            .disabled(!ready)
                            .on_toggle(|s: &mut State| {
                                s.tools.bulk.clear_comments = !s.tools.bulk.clear_comments
                            })
                            .build(kit)
                            .key("bulk-clear-comments"),
                    ),
            );
            Collapsible::new(clear_label, bulk.clear_fields_open)
                .arrow_always()
                .disabled(!ready)
                .on_toggle(|s: &mut State| {
                    s.tools.bulk.clear_fields_open = !s.tools.bulk.clear_fields_open
                })
                .child(clear_drawer)
                .build(kit)
                .key("toggle-bulk-clear-fields")
        })
        .child(
            Field::new()
                .label("Rating")
                .control(rating_row)
                .build(kit)
                .key("bulk-rating-col"),
        )
        .child(
            row()
                .key("bulk-case-cover-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    Field::new()
                        .label("Change title case")
                        .control(case_row)
                        .build(kit),
                )
                .child(Field::new().label("Covers").control(cover_row).build(kit)),
        )
}

fn custom_tab_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let mut tab_body = col().key("bulk-tab-custom").w_full().gap(12.);
    let cols: Vec<_> = s
        .library
        .as_ref()
        .map(|l| {
            l.custom_columns
                .iter()
                .filter(|c| c.editable)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if cols.is_empty() {
        return tab_body
            .child(muted("This library has no editable custom columns yet.", p))
            .child(row().child(tonal_button(
                "bulk-goto-custom-cols",
                "Create custom column…",
                p,
                ready,
                |s, _| s.tools.open_columns_tab(),
            )));
    }
    tab_body = tab_body.child(muted(
        "Update or clear custom fields across all targeted books.",
        p,
    ));
    for col_info in cols {
        let key = col_info.key.clone();
        let clearing = bulk.custom_clears.contains(&key);
        let te = bulk.custom_values.get(&key).unwrap_or(&s.scratch_edit);
        let k_clear = key.clone();
        let mut hdr = row()
            .w_full()
            .min_h(theme::ACTION_HEIGHT)
            .center_y()
            .gap(8.)
            .child(field_label(&col_info.name, p).grow(1.).min_w(0.).truncate())
            .child(badge(
                crate::tools::custom_column_type_label(&col_info.kind),
                BadgeTone::Subtle,
                p,
            ))
            .child(
                rune_kit::Checkbox::new(clearing)
                    .label("Clear")
                    .disabled(!ready)
                    .on_toggle(move |s: &mut State| {
                        if !s.tools.bulk.custom_clears.remove(&k_clear) {
                            s.tools.bulk.custom_clears.insert(k_clear.clone());
                            if let Some(df) = s.tools.bulk.custom_dates.get_mut(&k_clear) {
                                df.close_picker();
                            }
                            if let Some(sel) = s.tools.bulk.custom_selects.get_mut(&k_clear) {
                                sel.close();
                            }
                        }
                    })
                    .build(kit)
                    .key(format!("bulk-custom-clear-{key}")),
            );
        if col_info.kind == "datetime" && !clearing {
            let k_today = key.clone();
            hdr = hdr.child(button(
                &format!("bulk-custom-today-{key}"),
                "Today",
                p,
                ready,
                move |s, _| {
                    let today = bindery_catalogue::local_today();
                    let parsed = theme::parse_date_value(&today);
                    s.tools
                        .bulk
                        .custom_values
                        .insert(k_today.clone(), TextEdit::new(today));
                    s.tools
                        .bulk
                        .custom_dates
                        .insert(k_today.clone(), DateFieldState::new(parsed));
                },
            ));
        }
        let mut col_box = col()
            .key(format!("bulk-custom-row-{key}"))
            .w_full()
            .gap(4.)
            .child(hdr);
        if !clearing {
            if col_info.kind == "bool" {
                let cur = te.text.trim().to_ascii_lowercase();
                let sel = match cur.as_str() {
                    "true" => 1,
                    "false" => 2,
                    _ => 0,
                };
                let k_set = key.clone();
                col_box = col_box.child(row().child(segmented_control(
                    format!("bulk-custom-bool-{key}"),
                    &col_info.name,
                    &["Keep", "Yes", "No"],
                    sel,
                    p,
                    ready,
                    move |s, idx, _| {
                        let val = match idx {
                            1 => "true",
                            2 => "false",
                            _ => "",
                        };
                        s.tools
                            .bulk
                            .custom_values
                            .insert(k_set.clone(), TextEdit::new(val));
                    },
                )));
            } else if col_info.kind == "rating" {
                let raw = te.text.trim();
                let sel = if raw.is_empty() {
                    0
                } else {
                    match raw.parse::<f64>() {
                        Ok(n) if n <= 0.0 => 1,
                        Ok(n) => ((n / 2.0).round() as usize).clamp(1, 5) + 1,
                        Err(_) => 0,
                    }
                };
                let k_set = key.clone();
                col_box = col_box.child(row().child(segmented_control(
                    format!("bulk-custom-rating-{key}"),
                    &col_info.name,
                    &["Keep", "Clear", "1 ★", "2 ★", "3 ★", "4 ★", "5 ★"],
                    sel,
                    p,
                    ready,
                    move |s, idx, _| {
                        let val = match idx {
                            1 => "0",
                            2 => "2",
                            3 => "4",
                            4 => "6",
                            5 => "8",
                            6 => "10",
                            _ => "",
                        };
                        s.tools
                            .bulk
                            .custom_values
                            .insert(k_set.clone(), TextEdit::new(val));
                    },
                )));
            } else if col_info.kind == "enumeration" {
                let keep_label = if col_info.enum_values.iter().any(|v| v == "Keep existing") {
                    "(Keep existing)"
                } else {
                    "Keep existing"
                };
                let mut options = Vec::with_capacity(col_info.enum_values.len() + 2);
                options.push(rune_kit::SelectOption::new("", keep_label));
                options.extend(
                    col_info
                        .enum_values
                        .iter()
                        .map(|v| rune_kit::SelectOption::new(v.as_str(), v.as_str())),
                );
                if !te.text.is_empty() && !col_info.enum_values.iter().any(|v| v == &te.text) {
                    options.push(rune_kit::SelectOption::new(
                        te.text.as_str(),
                        te.text.as_str(),
                    ));
                }
                let sel_state = bulk.custom_selects.get(&key).unwrap_or(&s.scratch_select);
                let k_open = key.clone();
                let k_set = key.clone();
                col_box = col_box.child(
                    rune_kit::Select::options(format!("bulk-custom-enum-{key}"), options)
                        .appearance(rune_kit::SelectAppearance::Field)
                        .control_size(rune_kit::ControlSize::Large)
                        .fill()
                        .label(col_info.name.clone())
                        .current(Some(te.text.as_str()))
                        .open_state(sel_state, move |s: &mut State| {
                            s.tools
                                .bulk
                                .custom_selects
                                .entry(k_open.clone())
                                .or_default()
                        })
                        .disabled(!ready)
                        .on_choose(move |s: &mut State, val: &str, _| {
                            s.tools
                                .bulk
                                .custom_values
                                .insert(k_set.clone(), TextEdit::new(val));
                        })
                        .build(kit, overlays),
                );
            } else if col_info.kind == "datetime" {
                let date_state = bulk.custom_dates.get(&key).unwrap_or(&s.scratch_date);
                let k_edit = key.clone();
                let k_change = key.clone();
                col_box = col_box.child(
                    theme::date_field(
                        date_state,
                        format!("bulk-custom-input-{key}"),
                        &col_info.name,
                        ready,
                        move |s: &mut State| {
                            s.tools
                                .bulk
                                .custom_dates
                                .entry(k_edit.clone())
                                .or_insert_with(DateFieldState::empty)
                        },
                    )
                    .on_change(move |s: &mut State, date: Option<rune_kit::DateValue>| {
                        s.tools.bulk.custom_values.insert(
                            k_change.clone(),
                            TextEdit::new(date.map(|d| d.to_string()).unwrap_or_default()),
                        );
                    })
                    .build(kit, overlays),
                );
            } else {
                let k_acc = key.clone();
                col_box = col_box.child(text_field(
                    te,
                    format!("bulk-custom-input-{key}"),
                    &col_info.name,
                    "Leave blank to keep existing",
                    p,
                    ready,
                    move |s: &mut State| {
                        s.tools
                            .bulk
                            .custom_values
                            .entry(k_acc.clone())
                            .or_insert_with(|| TextEdit::new(""))
                    },
                ));
                let existing_vals = s.completion_values(&key);
                if !existing_vals.is_empty() {
                    let mut chips = row().w_full().gap(8.).flex_wrap();
                    for (i, val) in existing_vals.into_iter().take(10).enumerate() {
                        let k_pick = key.clone();
                        let v_pick = val.clone();
                        let multi = col_info.multiple;
                        let is_names = col_info.separator == " & ";
                        chips = chips.child(
                            crate::theme::value_button(&val)
                                .variant(rune_kit::ButtonVariant::Outline)
                                .disabled(!ready)
                                .on_press(move |s: &mut State| {
                                    let cur = s
                                        .tools
                                        .bulk
                                        .custom_values
                                        .get(&k_pick)
                                        .map(|t| t.text.clone())
                                        .unwrap_or_default();
                                    let next = apply_completion_value_with_sep(
                                        &k_pick, &cur, &v_pick, multi, is_names,
                                    );
                                    s.tools
                                        .bulk
                                        .custom_values
                                        .insert(k_pick.clone(), TextEdit::new(next));
                                })
                                .build(kit)
                                .max_w_full()
                                .key(format!("bulk-custom-pick-{key}-{i}")),
                        );
                    }
                    col_box = col_box.child(chips);
                }
            }
        }
        tab_body = tab_body.child(col_box);
    }
    tab_body
}

fn search_replace_tab_view(s: &State, has_targets: bool, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let mut sr_fields: Vec<(String, String)> = SR_BUILTIN_FIELDS
        .iter()
        .map(|(k, l)| ((*k).to_owned(), (*l).to_owned()))
        .collect();
    if let Some(lib) = &s.library {
        for c in &lib.custom_columns {
            if c.editable {
                sr_fields.push((c.key.clone(), c.name.clone()));
            }
        }
    }
    let field_options: Vec<rune_kit::ComboboxOption> = sr_fields
        .iter()
        .map(|(k, lbl)| rune_kit::ComboboxOption::new(k.clone(), lbl.clone()))
        .collect();
    let mut dest_options = vec![rune_kit::ComboboxOption::new("__same__", "Same as search")];
    dest_options.extend(field_options.iter().cloned());
    let field_current_label = field_options
        .iter()
        .find(|o| o.id == bulk.sr_field)
        .map(|o| o.label.as_str());
    let field_picker = rune_kit::Combobox::new(
        "bulk-sr-field",
        &bulk.sr_field_combo,
        &field_options,
        |s: &mut State| &mut s.tools.bulk.sr_field_combo,
    )
    .label("Search field")
    .current(Some(bulk.sr_field.as_str()))
    .search_placeholder("Filter fields…")
    .fill()
    .trigger(theme::combobox_trigger(theme::ComboboxTriggerSpec {
        key: "bulk-sr-field",
        current: field_current_label,
        placeholder: "Choose field…",
        label: "Search field",
        width: None,
        fill: true,
        disabled: !ready,
        p,
    }))
    .disabled(!ready)
    .on_choose(|s: &mut State, picked: &str, _| {
        s.tools.bulk.sr_field = picked.to_owned();
        s.tools.bulk.sr_preview.clear();
    })
    .build(kit, overlays);
    let dest_current = bulk.sr_dest.as_deref().unwrap_or("__same__");
    let dest_current_label = dest_options
        .iter()
        .find(|o| o.id == dest_current)
        .map(|o| o.label.as_str());
    let dest_picker = rune_kit::Combobox::new(
        "bulk-sr-dest",
        &bulk.sr_dest_combo,
        &dest_options,
        |s: &mut State| &mut s.tools.bulk.sr_dest_combo,
    )
    .label("Destination field")
    .current(Some(dest_current))
    .search_placeholder("Filter destination…")
    .fill()
    .trigger(theme::combobox_trigger(theme::ComboboxTriggerSpec {
        key: "bulk-sr-dest",
        current: dest_current_label,
        placeholder: "Choose destination…",
        label: "Destination field",
        width: None,
        fill: true,
        disabled: !ready,
        p,
    }))
    .disabled(!ready)
    .on_choose(|s: &mut State, picked: &str, _| {
        s.tools.bulk.sr_dest = if picked == "__same__" {
            None
        } else {
            Some(picked.to_owned())
        };
        s.tools.bulk.sr_preview.clear();
    })
    .build(kit, overlays);
    let mode_idx = match bulk.sr_mode {
        ReplaceMode::Replace => 0,
        ReplaceMode::Prepend => 1,
        ReplaceMode::Append => 2,
    };
    let mode_ctrl = row().child(segmented_control(
        "bulk-sr-mode",
        "Write mode",
        &["Replace", "Prepend", "Append"],
        mode_idx,
        p,
        ready,
        |s, idx, _| {
            s.tools.bulk.sr_mode = match idx {
                1 => ReplaceMode::Prepend,
                2 => ReplaceMode::Append,
                _ => ReplaceMode::Replace,
            };
            s.tools.bulk.sr_preview.clear();
        },
    ));
    let mut tab_body = col()
        .key("bulk-tab-sr")
        .w_full()
        .gap(12.)
        .child(muted(
            "Search and replace text (literal or regular expression) in place or into another destination field.",
            p,
        ))
        .child(
            row()
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    Field::new()
                        .label("Search field")
                        .control(field_picker)
                        .build(kit)
                        .grow(1.)
                        .min_w(200.),
                )
                .child(
                    Field::new()
                        .label("Destination field")
                        .control(dest_picker)
                        .build(kit)
                        .grow(1.)
                        .min_w(200.),
                )
                .child(
                    Field::new()
                        .label("Write mode")
                        .control(mode_ctrl)
                        .build(kit),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(
                    Field::new()
                        .label("Search for")
                        .control(
                            theme::text_input_control(
                                &bulk.sr_search,
                                "Search for",
                                "Pattern or text",
                                p,
                                ready,
                                |s| &mut s.tools.bulk.sr_search,
                            )
                            .on_change(|s: &mut State, _| s.tools.bulk.sr_preview.clear())
                            .build(kit)
                            .key("bulk-sr-search"),
                        )
                        .build(kit)
                        .grow(1.)
                        .min_w(0.),
                )
                .child(
                    Field::new()
                        .label("Replace with")
                        .control(
                            theme::text_input_control(
                                &bulk.sr_replace,
                                "Replace with",
                                "Replacement text",
                                p,
                                ready,
                                |s| &mut s.tools.bulk.sr_replace,
                            )
                            .on_change(|s: &mut State, _| s.tools.bulk.sr_preview.clear())
                            .build(kit)
                            .key("bulk-sr-replace"),
                        )
                        .build(kit)
                        .grow(1.)
                        .min_w(0.),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .center_y()
                .flex_wrap()
                .child(theme::switch_control(
                    "bulk-sr-regex",
                    "Regular expression",
                    bulk.sr_regex,
                    p,
                    ready,
                    |s| {
                        s.tools.bulk.sr_regex = !s.tools.bulk.sr_regex;
                        s.tools.bulk.sr_preview.clear();
                    },
                ))
                .child(theme::switch_control(
                    "bulk-sr-case",
                    "Case sensitive",
                    bulk.sr_case_sensitive,
                    p,
                    ready,
                    |s| {
                        s.tools.bulk.sr_case_sensitive = !s.tools.bulk.sr_case_sensitive;
                        s.tools.bulk.sr_preview.clear();
                    },
                ))
                .child(tonal_button(
                    "bulk-sr-preview",
                    "Preview matches",
                    p,
                    ready && !bulk.sr_search.text.is_empty() && has_targets,
                    |s, _| s.preview_bulk_sr(),
                )),
        );
    if !bulk.sr_preview.is_empty() {
        let mut prev = theme::inset_panel(p)
            .key("bulk-sr-preview-list")
            .gap(8.)
            .child(section("Preview", p));
        for (id, before, after) in &bulk.sr_preview {
            let book_title = s
                .library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == *id))
                .map(|b| b.title.as_str())
                .unwrap_or("Untitled book");
            let change = if before == after {
                format!("{before} (unchanged)")
            } else {
                format!("{before}  →  {after}")
            };
            prev = prev.child(
                col()
                    .w_full()
                    .min_w(0.)
                    .gap(2.)
                    .child(title_sm(book_title, p).min_w(0.).truncate())
                    .child(muted(change, p).min_w(0.).wrap_anywhere()),
            );
        }
        tab_body = tab_body.child(prev);
    }
    tab_body
}

pub(crate) fn view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let (target_ids, scope_label) = s.bulk_target_ids();

    let custom_count = s.library.as_ref().map_or(0, |l| {
        l.custom_columns.iter().filter(|c| c.editable).count()
    });
    let custom_tab_label = format!("Custom ({custom_count})");
    let tab_idx = match bulk.tab {
        BulkTab::Basic => 0,
        BulkTab::Custom => 1,
        BulkTab::SearchReplace => 2,
    };
    let tabs = row().child(segmented_tabs(
        "bulk-tabs",
        "Bulk metadata sections",
        &["Basic", custom_tab_label.as_str(), "Search & replace"],
        tab_idx,
        p,
        ready,
        |s, idx, _| {
            s.tools.bulk.close_popovers();
            match idx {
                0 => s.tools.bulk.tab = BulkTab::Basic,
                1 => {
                    if let Some(lib) = &s.library {
                        let cols = lib.custom_columns.clone();
                        s.tools.bulk.sync_custom_columns(&cols);
                    }
                    s.tools.bulk.tab = BulkTab::Custom;
                }
                _ => s.tools.bulk.tab = BulkTab::SearchReplace,
            }
        },
    ));

    let tab_body = match bulk.tab {
        BulkTab::Basic => basic_tab_view(s, p, overlays),
        BulkTab::Custom => custom_tab_view(s, p, overlays),
        BulkTab::SearchReplace => search_replace_tab_view(s, !target_ids.is_empty(), p, overlays),
    };

    if let Some((ids, _, summary)) = &bulk.confirm {
        let mut bullets = col().w_full().shrink_by(0.).gap(4.);
        for item in summary {
            bullets = bullets.child(muted(format!("• {item}"), p).min_w(0.).wrap_anywhere());
        }
        let apply_label = format!("Update {}", theme::plural(ids.len(), "book", "books"));
        Dialog::new("bulk-confirm", "Review bulk changes")
            .open(true)
            .fit()
            .width(480.)
            .description(format!(
                "These changes will be applied to {}:",
                theme::plural(ids.len(), "book", "books")
            ))
            .close_disabled(s.busy)
            .on_close(|s: &mut State| s.tools.bulk.confirm = None)
            .body_padded(true)
            .body_scrollable(true)
            .child(bullets)
            .footer(
                row()
                    .key("bulk-confirm-card")
                    .w_full()
                    .gap(8.)
                    .flex_wrap()
                    .justify_end()
                    .child(button("cancel-bulk", "Cancel", p, ready, |s, _| {
                        s.tools.bulk.confirm = None
                    }))
                    .child(filled_button(
                        "apply-bulk",
                        &apply_label,
                        p,
                        ready,
                        |s, _| s.apply_bulk_edit(),
                    )),
            )
            .build(kit, overlays);
    }

    theme::page_card(p)
        .key("bulk-editor-card")
        .child(
            row()
                .w_full()
                .center_y()
                .flex_wrap()
                .gap(8.)
                .child(heading("Bulk metadata edit", 18., p).grow(1.))
                .child(badge(scope_label, BadgeTone::Neutral, p)),
        )
        .child(tabs)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(tab_body)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(
            row()
                .gap(8.)
                .pt(4.)
                .child(button("reset-bulk", "Clear fields", p, ready, |s, _| {
                    s.tools.bulk.reset_fields();
                    if let Some(lib) = &s.library {
                        s.tools.bulk.sync_custom_columns(&lib.custom_columns);
                    }
                }))
                .child(filled_button(
                    "preview-bulk",
                    "Review changes…",
                    p,
                    ready && !target_ids.is_empty(),
                    |s, _| s.preview_bulk_edit(),
                )),
        )
}
