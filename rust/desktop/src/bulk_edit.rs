//! Bulk metadata editor (Basic metadata tab + Search & replace tab with live preview).
use crate::{
    State, Update,
    metadata::{apply_completion_value, apply_completion_value_with_sep, completion_suggestions},
    theme::{self, Palette},
    ui::{
        BadgeTone, badge, button, card, elevated_card, field_label, filled_button, heading, muted,
        section, segmented_control, segmented_tabs, subtle_divider, text_field, tonal_button,
    },
};
use bindery_catalogue::bulk::{self, BulkEdit, CoverAction, ReplaceMode, SearchReplace, TitleCase};
use rune::{El, TextEdit, col, row};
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
    pub(crate) series_start: TextEdit,
    pub(crate) series_step: TextEdit,
    pub(crate) rating: Option<u8>,
    pub(crate) languages: TextEdit,
    pub(crate) clear_languages: bool,
    pub(crate) pubdate: TextEdit,
    pub(crate) pubdate_field: rune_kit::DateFieldState,
    pub(crate) clear_pubdate: bool,
    pub(crate) clear_comments: bool,
    pub(crate) add_tags: TextEdit,
    pub(crate) remove_tags: TextEdit,
    pub(crate) clear_tags: bool,
    pub(crate) swap_title_author: bool,
    pub(crate) title_case: Option<TitleCase>,
    pub(crate) case_select_open: bool,
    pub(crate) cover: Option<CoverAction>,
    pub(crate) cover_select_open: bool,
    pub(crate) custom_values: BTreeMap<String, TextEdit>,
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
    pub(crate) confirm: Option<(Vec<i64>, BulkEdit, String)>,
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
            series_start: TextEdit::new("1"),
            series_step: TextEdit::new("1"),
            rating: None,
            languages: TextEdit::new(""),
            clear_languages: false,
            pubdate: TextEdit::new(""),
            pubdate_field: rune_kit::DateFieldState::empty(),
            clear_pubdate: false,
            clear_comments: false,
            add_tags: TextEdit::new(""),
            remove_tags: TextEdit::new(""),
            clear_tags: false,
            swap_title_author: false,
            title_case: None,
            case_select_open: false,
            cover: None,
            cover_select_open: false,
            custom_values: BTreeMap::new(),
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
    pub(crate) fn reset_fields(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn sync_custom_columns(
        &mut self,
        cols: &[bindery_catalogue::library::CustomColumnSummary],
    ) {
        for c in cols {
            if c.kind != "composite" {
                self.custom_values
                    .entry(c.key.clone())
                    .or_insert_with(|| TextEdit::new(""));
            }
        }
    }

    pub(crate) fn build_spec(&self) -> (BulkEdit, Vec<String>) {
        let mut spec = BulkEdit::default();
        let mut summary = Vec::new();
        let non_empty = |te: &TextEdit| {
            let t = te.text.trim();
            (!t.is_empty()).then(|| t.to_owned())
        };
        if let Some(v) = non_empty(&self.authors) {
            summary.push(format!("authors → {v}"));
            spec.authors = Some(v);
        }
        if self.auto_author_sort {
            summary.push("auto-set author sort".into());
            spec.auto_author_sort = true;
        } else if let Some(v) = non_empty(&self.author_sort) {
            summary.push(format!("author sort → {v}"));
            spec.author_sort = Some(v);
        }
        if self.auto_title_sort {
            summary.push("auto-set title sort".into());
            spec.auto_title_sort = true;
        }
        if self.clear_publisher {
            summary.push("clear publisher".into());
            spec.clear_publisher = true;
        } else if let Some(v) = non_empty(&self.publisher) {
            summary.push(format!("publisher → {v}"));
            spec.publisher = Some(v);
        }
        if self.clear_series {
            summary.push("clear series".into());
            spec.clear_series = true;
        } else if let Some(v) = non_empty(&self.series) {
            if self.auto_number_series {
                let start = self
                    .series_start
                    .text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or(1.0);
                let step = self
                    .series_step
                    .text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .unwrap_or(1.0);
                summary.push(format!(
                    "series → {v} (auto-numbered from {start}, +{step})"
                ));
                spec.series_start = Some(start);
                spec.series_step = Some(step);
            } else {
                summary.push(format!("series → {v}"));
            }
            spec.series = Some(v);
            spec.auto_number_series = self.auto_number_series;
        }
        if let Some(r) = self.rating {
            summary.push(if r == 0 {
                "clear rating".into()
            } else {
                format!("rating → {r}★")
            });
            spec.rating = Some(r.to_string());
        }
        if self.clear_languages {
            summary.push("clear languages".into());
            spec.clear_languages = true;
        } else if let Some(v) = non_empty(&self.languages) {
            summary.push(format!("languages → {v}"));
            spec.languages = Some(v);
        }
        if self.clear_pubdate {
            summary.push("clear pubdate".into());
            spec.clear_pubdate = true;
        } else if let Some(v) = non_empty(&self.pubdate) {
            summary.push(format!("pubdate → {v}"));
            spec.pubdate = Some(v);
        }
        if self.clear_comments {
            summary.push("clear description".into());
            spec.clear_comments = true;
        }
        if self.clear_tags {
            summary.push("clear existing tags".into());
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
            summary.push(format!("add tags: {}", spec.add_tags.join(", ")));
        }
        spec.remove_tags = split_csv(&self.remove_tags);
        if !spec.remove_tags.is_empty() {
            summary.push(format!("remove tags: {}", spec.remove_tags.join(", ")));
        }
        if self.swap_title_author {
            summary.push("swap title & author".into());
            spec.swap_title_author = true;
        }
        if let Some(tc) = self.title_case {
            let label = match tc {
                TitleCase::Title => "Title Case",
                TitleCase::Sentence => "Sentence case",
                TitleCase::Upper => "UPPERCASE",
                TitleCase::Lower => "lowercase",
            };
            summary.push(format!("title case → {label}"));
            spec.title_case = Some(tc);
        }
        if let Some(cover) = self.cover {
            summary.push(match cover {
                CoverAction::Remove => "remove covers".into(),
                CoverAction::Generate => "generate covers".into(),
                CoverAction::FromEbook => "extract covers from ebook".into(),
                CoverAction::Trim => "trim cover borders".into(),
            });
            spec.cover = Some(cover);
        }
        for key in &self.custom_clears {
            summary.push(format!("clear {key}"));
            spec.custom.insert(key.clone(), String::new());
        }
        for (key, te) in &self.custom_values {
            if self.custom_clears.contains(key) {
                continue;
            }
            if let Some(val) = non_empty(te) {
                summary.push(format!("{key} → “{val}”"));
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
            let target = sr.destination.as_deref().unwrap_or(&sr.field);
            summary.push(format!(
                "replace “{}” → “{}” ({} → {})",
                sr.search, sr.replace, sr.field, target
            ));
            spec.search_replace = Some(sr);
        }
        (spec, summary)
    }
}

impl State {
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
        let label = if let Some(vl) = &self.active_virtual_library {
            format!("Virtual library “{vl}” ({})", ids.len())
        } else if self.query.text.trim().is_empty() && self.tag_filters.is_empty() {
            format!("Entire library ({})", ids.len())
        } else {
            format!("Current search ({})", ids.len())
        };
        (ids, label)
    }

    pub(crate) fn open_bulk_editor(&mut self) {
        self.tools_visible = true;
        self.devices.visible = false;
        self.protected = Default::default();
        self.tools.bulk.confirm = None;
        self.tools.bulk.sr_preview.clear();
        if let Some(lib) = &self.library {
            self.tools.bulk.sync_custom_columns(&lib.custom_columns);
        }
        self.tools.open_bulk_tab();
        self.message.clear();
    }

    pub(crate) fn preview_bulk_sr(&mut self) {
        let Some(root) = self.root() else { return };
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.message = "No matching books to preview.".into();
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
        match bulk::preview_search_replace(&root, &ids, &sr, 6) {
            Ok(rows) => {
                self.tools.bulk.sr_preview = rows;
                self.message.clear();
            }
            Err(e) => self.message = e.to_string(),
        }
    }

    pub(crate) fn preview_bulk_edit(&mut self) {
        let (ids, _) = self.bulk_target_ids();
        if ids.is_empty() {
            self.message = "No books targeted for bulk edit.".into();
            return;
        }
        let (spec, summary) = self.tools.bulk.build_spec();
        if summary.is_empty() {
            self.message = "Fill in at least one change before applying.".into();
            return;
        }
        self.tools.bulk.confirm = Some((ids, spec, summary.join(" · ")));
        self.message.clear();
    }

    pub(crate) fn apply_bulk_edit(&mut self) {
        let (Some(root), Some((ids, spec, _))) = (self.root(), self.tools.bulk.confirm.take())
        else {
            return;
        };
        self.run("Applying bulk metadata changes…", move || {
            let report = bulk::apply(&root, &ids, &spec).map_err(|e| e.to_string())?;
            let msg = if report.errors.is_empty() {
                format!("Updated {} books.", report.updated)
            } else {
                format!(
                    "Updated {} books with {} error(s): {}",
                    report.updated,
                    report.errors.len(),
                    report.errors.join("; ")
                )
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg))
        });
    }
}

fn labeled_input(
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &TextEdit,
    p: Palette,
    ready: bool,
    accessor: fn(&mut State) -> &mut TextEdit,
) -> El {
    col()
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(
            row()
                .w_full()
                .min_h(32.)
                .center_y()
                .child(field_label(label, p)),
        )
        .child(text_field(
            edit,
            key,
            label,
            placeholder,
            p,
            ready,
            accessor,
        ))
        .grow(1.)
}

struct PickerField<'a> {
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &'a TextEdit,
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
        accessor,
    } = field;
    let ready = !s.busy;
    let kit = theme::kit_ref(p);
    let completion_key = if key == "add_tags" || key == "remove_tags" {
        "tags"
    } else {
        key
    };
    let multi = matches!(completion_key, "authors" | "tags" | "languages");
    let values = s
        .library
        .as_ref()
        .map(|l| l.completion_values(completion_key))
        .unwrap_or_default();
    let focused = s.tools.bulk.focused_field.as_deref() == Some(key);

    let mut hdr = row()
        .w_full()
        .min_h(32.)
        .center_y()
        .gap(6.)
        .child(field_label(label, p).grow(1.));
    if !values.is_empty() {
        let options: Vec<rune_kit::ComboboxOption> = values
            .iter()
            .map(|v| rune_kit::ComboboxOption::new(v.clone(), v.clone()))
            .collect();
        let default_combo = rune_kit::ComboboxState::default();
        let combo_state = s.tools.bulk.pick_combos.get(key).unwrap_or(&default_combo);
        let trigger = rune_kit::Button::new("Pick…")
            .variant(rune_kit::ButtonVariant::Outline)
            .control_size(rune_kit::ControlSize::Regular)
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
        let ranked = completion_suggestions(completion_key, &edit.text, &values, false, false, 8);
        if !ranked.is_empty() {
            let mut chips = row().w_full().gap(5.).flex_wrap();
            for (i, val) in ranked.into_iter().enumerate() {
                let picked = val.clone();
                chips = chips.child(
                    rune_kit::Button::new(&val)
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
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
                        .key(format!("bulk-pick-{key}-{i}")),
                );
            }
            box_col = box_col.child(
                col()
                    .key(format!("bulk-tray-{key}"))
                    .w_full()
                    .padding(8.)
                    .radius(10.)
                    .fill(p.surface_container)
                    .border(1., p.outline_variant)
                    .child(chips),
            );
        }
    }
    box_col
}

pub(crate) fn view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let (target_ids, scope_label) = s.bulk_target_ids();

    if let Some((ids, _, summary)) = &bulk.confirm {
        return elevated_card(p)
            .key("bulk-confirm-card")
            .w_full()
            .padding(20.)
            .gap(12.)
            .child(heading("Confirm bulk metadata update", 18., p))
            .child(muted(
                format!("Apply to {} books: {summary}?", ids.len()),
                p,
            ))
            .child(
                row()
                    .gap(8.)
                    .pt(4.)
                    .child(filled_button(
                        "apply-bulk",
                        "Apply changes",
                        p,
                        ready,
                        |s, _| s.apply_bulk_edit(),
                    ))
                    .child(button("cancel-bulk", "Cancel", p, ready, |s, _| {
                        s.tools.bulk.confirm = None
                    })),
            );
    }

    let custom_count = s.library.as_ref().map_or(0, |l| {
        l.custom_columns
            .iter()
            .filter(|c| c.kind != "composite")
            .count()
    });
    let custom_tab_label = format!("Custom metadata ({custom_count})");
    let tab_idx = match bulk.tab {
        BulkTab::Basic => 0,
        BulkTab::Custom => 1,
        BulkTab::SearchReplace => 2,
    };
    let tabs = row().child(segmented_tabs(
        "bulk-tabs",
        "Bulk metadata sections",
        &[
            "Basic metadata",
            custom_tab_label.as_str(),
            "Search & replace",
        ],
        tab_idx,
        p,
        ready,
        |s, idx, _| match idx {
            0 => s.tools.bulk.tab = BulkTab::Basic,
            1 => {
                if let Some(lib) = &s.library {
                    let cols = lib.custom_columns.clone();
                    s.tools.bulk.sync_custom_columns(&cols);
                }
                s.tools.bulk.tab = BulkTab::Custom;
            }
            _ => s.tools.bulk.tab = BulkTab::SearchReplace,
        },
    ));

    let mut content = card(p)
        .key("bulk-editor-card")
        .padding(18.)
        .gap(12.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(heading("Bulk metadata edit", 17., p).grow(1.))
                .child(badge(scope_label, BadgeTone::Neutral, p)),
        )
        .child(tabs)
        .child(subtle_divider(p));

    let mut tab_body = col()
        .key(match bulk.tab {
            BulkTab::Basic => "bulk-tab-basic",
            BulkTab::Custom => "bulk-tab-custom",
            BulkTab::SearchReplace => "bulk-tab-sr",
        })
        .w_full()
        .gap(12.);

    match bulk.tab {
        BulkTab::Basic => {
            let rating_selected = match bulk.rating {
                None => 0,
                Some(0) => 1,
                Some(star) => usize::from(star).clamp(1, 5) + 1,
            };
            let rating_row = row().child(segmented_control(
                "bulk-rating",
                "Bulk rating",
                &["Keep", "Clear", "★", "★★", "★★★", "★★★★", "★★★★★"],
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

            let case_options = ["Keep case", "Title Case", "Sentence case", "UPPER", "lower"];
            let case_current = match bulk.title_case {
                None => "Keep case",
                Some(TitleCase::Title) => "Title Case",
                Some(TitleCase::Sentence) => "Sentence case",
                Some(TitleCase::Upper) => "UPPER",
                Some(TitleCase::Lower) => "lower",
            };
            let case_row = row().child(
                rune_kit::Select::new("bulk-case", &case_options)
                    .label("Change title case")
                    .current(Some(case_current))
                    .appearance(rune_kit::SelectAppearance::Field)
                    .width(200.)
                    .open(bulk.case_select_open)
                    .disabled(!ready)
                    .on_toggle(|s: &mut State| {
                        s.tools.bulk.case_select_open = !s.tools.bulk.case_select_open
                    })
                    .on_close(|s: &mut State| s.tools.bulk.case_select_open = false)
                    .on_choose(|s: &mut State, picked: &str, _| {
                        s.tools.bulk.case_select_open = false;
                        s.tools.bulk.title_case = match picked {
                            "Title Case" => Some(TitleCase::Title),
                            "Sentence case" => Some(TitleCase::Sentence),
                            "UPPER" => Some(TitleCase::Upper),
                            "lower" => Some(TitleCase::Lower),
                            _ => None,
                        };
                    })
                    .build(kit, overlays),
            );

            let cover_options = [
                "Keep covers",
                "Generate covers",
                "From ebook",
                "Trim borders",
                "Remove covers",
            ];
            let cover_current = match bulk.cover {
                None => "Keep covers",
                Some(CoverAction::Generate) => "Generate covers",
                Some(CoverAction::FromEbook) => "From ebook",
                Some(CoverAction::Trim) => "Trim borders",
                Some(CoverAction::Remove) => "Remove covers",
            };
            let cover_row = row().child(
                rune_kit::Select::new("bulk-cover", &cover_options)
                    .label("Cover action")
                    .current(Some(cover_current))
                    .appearance(rune_kit::SelectAppearance::Field)
                    .width(200.)
                    .open(bulk.cover_select_open)
                    .disabled(!ready)
                    .on_toggle(|s: &mut State| {
                        s.tools.bulk.cover_select_open = !s.tools.bulk.cover_select_open
                    })
                    .on_close(|s: &mut State| s.tools.bulk.cover_select_open = false)
                    .on_choose(|s: &mut State, picked: &str, _| {
                        s.tools.bulk.cover_select_open = false;
                        s.tools.bulk.cover = match picked {
                            "Generate covers" => Some(CoverAction::Generate),
                            "From ebook" => Some(CoverAction::FromEbook),
                            "Trim borders" => Some(CoverAction::Trim),
                            "Remove covers" => Some(CoverAction::Remove),
                            _ => None,
                        };
                    })
                    .build(kit, overlays),
            );

            let mut pubdate_picker = rune_kit::DateField::new(&bulk.pubdate_field)
                .key("bulk-input-pubdate")
                .label("Publication date")
                .width(None)
                .disabled(!ready || bulk.clear_pubdate)
                .on_edit(|s: &mut State| &mut s.tools.bulk.pubdate_field)
                .on_change(|s: &mut State, date: Option<rune_kit::DateValue>| {
                    s.tools.bulk.pubdate =
                        TextEdit::new(date.map(theme::format_date_value).unwrap_or_default());
                });
            if let Some(today) = theme::local_today_date() {
                pubdate_picker = pubdate_picker.today(today);
            }
            let pubdate_col = col()
                .w_full()
                .min_w(0.)
                .gap(4.)
                .child(
                    row()
                        .w_full()
                        .min_h(32.)
                        .center_y()
                        .child(field_label("Publication date", p)),
                )
                .child(pubdate_picker.build(kit, overlays))
                .grow(1.);

            tab_body = tab_body
                .child(muted(
                    "Only non-empty fields and enabled options will be modified across targeted books.",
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
                                    accessor: |s| &mut s.tools.bulk.authors,
                                },
                                p,
                                overlays,
                            )
                            .grow(1.),
                        )
                        .child(labeled_input(
                            "bulk-input-author-sort",
                            "Author sort",
                            "Leave blank to keep",
                            &bulk.author_sort,
                            p,
                            ready && !bulk.auto_author_sort,
                            |s| &mut s.tools.bulk.author_sort,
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
                        .gap(14.)
                        .flex_wrap()
                        .child(theme::switch_control(
                            "bulk-autonumber-series",
                            "Auto-number series",
                            bulk.auto_number_series,
                            p,
                            ready && !bulk.clear_series,
                            |s| {
                                s.tools.bulk.auto_number_series = !s.tools.bulk.auto_number_series
                            },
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
                            |s| {
                                s.tools.bulk.swap_title_author = !s.tools.bulk.swap_title_author
                            },
                        )),
                );
            if bulk.auto_number_series && !bulk.clear_series {
                tab_body = tab_body.child(
                    row()
                        .key("bulk-series-numbering-row")
                        .w_full()
                        .gap(12.)
                        .child(labeled_input(
                            "bulk-series-start",
                            "Start numbering at",
                            "1",
                            &bulk.series_start,
                            p,
                            ready,
                            |s| &mut s.tools.bulk.series_start,
                        ))
                        .child(labeled_input(
                            "bulk-series-step",
                            "Increment by",
                            "1",
                            &bulk.series_step,
                            p,
                            ready,
                            |s| &mut s.tools.bulk.series_step,
                        )),
                );
            }
            tab_body = tab_body
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            bulk_field_with_picker(
                                s,
                                PickerField {
                                    key: "add_tags",
                                    label: "Add tags (comma-separated)",
                                    placeholder: "e.g. Favorites, Read",
                                    edit: &bulk.add_tags,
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
                                    label: "Remove tags (comma-separated)",
                                    placeholder: "e.g. Draft, Unread",
                                    edit: &bulk.remove_tags,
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
                                    accessor: |s| &mut s.tools.bulk.languages,
                                },
                                p,
                                overlays,
                            )
                            .grow(1.),
                        )
                        .child(pubdate_col),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Clear existing fields", p))
                        .child(
                            row()
                                .w_full()
                                .gap(12.)
                                .flex_wrap()
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_series)
                                        .label("Clear series")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_series = !s.tools.bulk.clear_series
                                        })
                                        .build(kit)
                                        .key("bulk-clear-series"),
                                )
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_publisher)
                                        .label("Clear publisher")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_publisher =
                                                !s.tools.bulk.clear_publisher
                                        })
                                        .build(kit)
                                        .key("bulk-clear-publisher"),
                                )
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_tags)
                                        .label("Clear tags")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_tags = !s.tools.bulk.clear_tags
                                        })
                                        .build(kit)
                                        .key("bulk-clear-tags"),
                                )
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_languages)
                                        .label("Clear languages")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_languages =
                                                !s.tools.bulk.clear_languages
                                        })
                                        .build(kit)
                                        .key("bulk-clear-languages"),
                                )
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_pubdate)
                                        .label("Clear pubdate")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_pubdate = !s.tools.bulk.clear_pubdate
                                        })
                                        .build(kit)
                                        .key("bulk-clear-pubdate"),
                                )
                                .child(
                                    rune_kit::Checkbox::new(bulk.clear_comments)
                                        .label("Clear description")
                                        .disabled(!ready)
                                        .on_toggle(|s: &mut State| {
                                            s.tools.bulk.clear_comments =
                                                !s.tools.bulk.clear_comments
                                        })
                                        .build(kit)
                                        .key("bulk-clear-comments"),
                                ),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Rating", p))
                        .child(rating_row),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Change title case", p))
                        .child(case_row),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Covers", p))
                        .child(cover_row),
                );
        }
        BulkTab::Custom => {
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
                tab_body = tab_body
                    .child(muted("This library has no editable custom columns yet.", p))
                    .child(row().child(tonal_button(
                        "bulk-goto-custom-cols",
                        "Create custom column…",
                        p,
                        ready,
                        |s, _| s.tools.open_columns_tab(),
                    )));
            } else {
                tab_body = tab_body.child(muted(
                    "Set or clear multiple custom columns at once across targeted books.",
                    p,
                ));
                for col_info in cols {
                    let key = col_info.key.clone();
                    let clearing = bulk.custom_clears.contains(&key);
                    let empty_te = TextEdit::new("");
                    let te = bulk.custom_values.get(&key).unwrap_or(&empty_te);
                    let k_clear = key.clone();
                    let mut hdr = row()
                        .w_full()
                        .center_y()
                        .gap(6.)
                        .child(
                            field_label(&format!("{} ({})", col_info.name, col_info.key), p)
                                .grow(1.),
                        )
                        .child(badge(&col_info.kind, BadgeTone::Subtle, p))
                        .child(
                            rune_kit::Checkbox::new(clearing)
                                .label("Clear")
                                .disabled(!ready)
                                .on_toggle(move |s: &mut State| {
                                    if !s.tools.bulk.custom_clears.remove(&k_clear) {
                                        s.tools.bulk.custom_clears.insert(k_clear.clone());
                                    }
                                })
                                .build(kit)
                                .key(format!("bulk-custom-clear-{key}")),
                        );
                    if col_info.kind == "datetime" && !clearing {
                        let k_today = key.clone();
                        hdr = hdr.child(
                            rune_kit::Button::new("Today")
                                .variant(rune_kit::ButtonVariant::Outline)
                                .control_size(rune_kit::ControlSize::Small)
                                .disabled(!ready)
                                .on_press(move |s: &mut State| {
                                    s.tools.bulk.custom_values.insert(
                                        k_today.clone(),
                                        TextEdit::new(bindery_catalogue::local_today()),
                                    );
                                })
                                .build(kit)
                                .key(format!("bulk-custom-today-{key}")),
                        );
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
                            let existing_vals = s
                                .library
                                .as_ref()
                                .map(|l| l.completion_values(&key))
                                .unwrap_or_default();
                            if !existing_vals.is_empty() {
                                let mut chips = row().w_full().gap(4.).flex_wrap();
                                for (i, val) in existing_vals.into_iter().take(10).enumerate() {
                                    let k_pick = key.clone();
                                    let v_pick = val.clone();
                                    let multi = col_info.multiple;
                                    let is_names = col_info.separator == " & ";
                                    chips = chips.child(
                                        rune_kit::Button::new(&val)
                                            .variant(rune_kit::ButtonVariant::Outline)
                                            .control_size(rune_kit::ControlSize::Small)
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
                                            .key(format!("bulk-custom-pick-{key}-{i}")),
                                    );
                                }
                                col_box = col_box.child(chips);
                            }
                        }
                    }
                    tab_body = tab_body.child(col_box);
                }
            }
        }
        BulkTab::SearchReplace => {
            let mut sr_fields: Vec<(String, String)> = [
                ("title", "Title"),
                ("title_sort", "Title sort"),
                ("authors", "Authors"),
                ("author_sort", "Author sort"),
                ("series", "Series"),
                ("publisher", "Publisher"),
                ("tags", "Tags"),
                ("identifiers", "Identifiers"),
                ("comments", "Description"),
            ]
            .into_iter()
            .map(|(k, l)| (k.to_owned(), l.to_owned()))
            .collect();
            if let Some(lib) = &s.library {
                for c in &lib.custom_columns {
                    if c.kind != "composite" {
                        sr_fields.push((c.key.clone(), c.name.clone()));
                    }
                }
            }
            let field_options: Vec<rune_kit::ComboboxOption> = sr_fields
                .iter()
                .map(|(k, lbl)| rune_kit::ComboboxOption::new(k.clone(), lbl.clone()))
                .collect();
            let mut dest_options =
                vec![rune_kit::ComboboxOption::new("__same__", "Same as search")];
            dest_options.extend(field_options.iter().cloned());
            let field_picker = rune_kit::Combobox::new(
                "bulk-sr-field",
                &bulk.sr_field_combo,
                &field_options,
                |s: &mut State| &mut s.tools.bulk.sr_field_combo,
            )
            .label("Search field")
            .current(Some(bulk.sr_field.as_str()))
            .search_placeholder("Filter fields…")
            .width(240.)
            .disabled(!ready)
            .on_choose(|s: &mut State, picked: &str, _| {
                s.tools.bulk.sr_field = picked.to_owned();
                s.tools.bulk.sr_preview.clear();
            })
            .build(kit, overlays);
            let dest_current = bulk.sr_dest.as_deref().unwrap_or("__same__");
            let dest_picker = rune_kit::Combobox::new(
                "bulk-sr-dest",
                &bulk.sr_dest_combo,
                &dest_options,
                |s: &mut State| &mut s.tools.bulk.sr_dest_combo,
            )
            .label("Destination field")
            .current(Some(dest_current))
            .search_placeholder("Filter destination…")
            .width(240.)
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
            tab_body = tab_body
                .child(muted(
                    "Search and replace text (literal or regular expression) in place or into another destination field.",
                    p,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(16.)
                        .flex_wrap()
                        .child(
                            col()
                                .gap(4.)
                                .child(field_label("Search field", p))
                                .child(field_picker),
                        )
                        .child(
                            col()
                                .gap(4.)
                                .child(field_label("Destination field", p))
                                .child(dest_picker),
                        )
                        .child(
                            col()
                                .gap(4.)
                                .child(field_label("Write mode", p))
                                .child(mode_ctrl),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(labeled_input(
                            "bulk-sr-search",
                            "Search for",
                            "Pattern or text",
                            &bulk.sr_search,
                            p,
                            ready,
                            |s| &mut s.tools.bulk.sr_search,
                        ))
                        .child(labeled_input(
                            "bulk-sr-replace",
                            "Replace with",
                            "Replacement text",
                            &bulk.sr_replace,
                            p,
                            ready,
                            |s| &mut s.tools.bulk.sr_replace,
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .gap(14.)
                        .center_y()
                        .flex_wrap()
                        .child(theme::switch_control(
                            "bulk-sr-regex",
                            "Regular expression",
                            bulk.sr_regex,
                            p,
                            ready,
                            |s| s.tools.bulk.sr_regex = !s.tools.bulk.sr_regex,
                        ))
                        .child(theme::switch_control(
                            "bulk-sr-case",
                            "Case sensitive",
                            bulk.sr_case_sensitive,
                            p,
                            ready,
                            |s| {
                                s.tools.bulk.sr_case_sensitive = !s.tools.bulk.sr_case_sensitive
                            },
                        ))
                        .child(tonal_button(
                            "bulk-sr-preview",
                            "Preview matches",
                            p,
                            ready && !bulk.sr_search.text.is_empty() && !target_ids.is_empty(),
                            |s, _| s.preview_bulk_sr(),
                        )),
                );
            if !bulk.sr_preview.is_empty() {
                let mut prev = col()
                    .key("bulk-sr-preview-list")
                    .w_full()
                    .padding(12.)
                    .gap(6.)
                    .radius(10.)
                    .fill(p.surface_container)
                    .border(1., p.outline_variant)
                    .child(section("Preview (first books)", p));
                for (id, before, after) in &bulk.sr_preview {
                    let line = if before == after {
                        format!("#{id}: {before} (unchanged)")
                    } else {
                        format!("#{id}: {before}  →  {after}")
                    };
                    prev = prev.child(muted(line, p));
                }
                tab_body = tab_body.child(prev);
            }
        }
    }

    content = content.child(tab_body);

    content.child(subtle_divider(p)).child(
        row()
            .gap(8.)
            .pt(2.)
            .child(filled_button(
                "preview-bulk",
                "Review bulk update…",
                p,
                ready && !target_ids.is_empty(),
                |s, _| s.preview_bulk_edit(),
            ))
            .child(button("reset-bulk", "Reset form", p, ready, |s, _| {
                s.tools.bulk.reset_fields();
            })),
    )
}
