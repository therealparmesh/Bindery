//! Bulk metadata editor (Basic metadata tab + Search & replace tab with live preview).
use crate::{
    State, Update,
    metadata::{apply_completion_value, completion_suggestions},
    theme::Palette,
    ui::{
        badge, button, card, chip_button, elevated_card, field_label, filled_button, heading,
        muted, section, subtle_divider, text_field, tonal_button,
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
    pub(crate) clear_pubdate: bool,
    pub(crate) clear_comments: bool,
    pub(crate) add_tags: TextEdit,
    pub(crate) remove_tags: TextEdit,
    pub(crate) clear_tags: bool,
    pub(crate) swap_title_author: bool,
    pub(crate) title_case: Option<TitleCase>,
    pub(crate) cover: Option<CoverAction>,
    pub(crate) custom_values: BTreeMap<String, TextEdit>,
    pub(crate) custom_clears: BTreeSet<String>,
    pub(crate) picker_field: Option<String>,
    pub(crate) focused_field: Option<String>,
    // Search & replace
    pub(crate) sr_field: String,
    pub(crate) sr_dest: Option<String>,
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
            clear_pubdate: false,
            clear_comments: false,
            add_tags: TextEdit::new(""),
            remove_tags: TextEdit::new(""),
            clear_tags: false,
            swap_title_author: false,
            title_case: None,
            cover: None,
            custom_values: BTreeMap::new(),
            custom_clears: BTreeSet::new(),
            picker_field: None,
            focused_field: None,
            sr_field: "title".into(),
            sr_dest: None,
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

    fn build_spec(&self) -> (BulkEdit, Vec<String>) {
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
        if let Some(v) = non_empty(&self.author_sort) {
            summary.push(format!("author sort → {v}"));
            spec.author_sort = Some(v);
        } else if self.auto_author_sort {
            summary.push("auto-set author sort".into());
            spec.auto_author_sort = true;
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

fn bulk_field_with_picker(
    s: &State,
    key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &TextEdit,
    accessor: fn(&mut State) -> &mut TextEdit,
    p: Palette,
) -> El {
    let ready = !s.busy;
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
    let open = s.tools.bulk.picker_field.as_deref() == Some(key);
    let focused = s.tools.bulk.focused_field.as_deref() == Some(key);

    let mut hdr = row()
        .w_full()
        .min_h(32.)
        .center_y()
        .gap(6.)
        .child(field_label(label, p).grow(1.));
    if !values.is_empty() {
        hdr = hdr.child(chip_button(
            &format!("bulk-pick-toggle-{key}"),
            if open { "Hide list" } else { "Pick…" },
            open,
            p,
            ready,
            move |s, _| {
                if s.tools.bulk.picker_field.as_deref() == Some(key) {
                    s.tools.bulk.picker_field = None;
                } else {
                    s.tools.bulk.picker_field = Some(key.to_owned());
                }
            },
        ));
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

    if (open || focused) && !values.is_empty() {
        let limit = if open { 20 } else { 8 };
        let ranked =
            completion_suggestions(completion_key, &edit.text, &values, false, open, limit);
        if !ranked.is_empty() {
            let mut chips = row().w_full().gap(5.).flex_wrap();
            for (i, val) in ranked.into_iter().enumerate() {
                let picked = val.clone();
                chips = chips.child(chip_button(
                    &format!("bulk-pick-{key}-{i}"),
                    &val,
                    false,
                    p,
                    ready,
                    move |s, _| {
                        let current = accessor(s).text.clone();
                        let updated =
                            apply_completion_value(completion_key, &current, &picked, false);
                        *accessor(s) = TextEdit::new(updated);
                        if !multi {
                            s.tools.bulk.picker_field = None;
                            if s.tools.bulk.focused_field.as_deref() == Some(key) {
                                s.tools.bulk.focused_field = None;
                            }
                        }
                    },
                ));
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

pub(crate) fn view(s: &State, p: Palette) -> El {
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
    let tabs = row()
        .w_full()
        .gap(6.)
        .flex_wrap()
        .child(chip_button(
            "bulk-tab-basic",
            "Basic metadata",
            bulk.tab == BulkTab::Basic,
            p,
            ready,
            |s, _| s.tools.bulk.tab = BulkTab::Basic,
        ))
        .child(chip_button(
            "bulk-tab-custom",
            &format!("Custom metadata ({custom_count})"),
            bulk.tab == BulkTab::Custom,
            p,
            ready,
            |s, _| {
                if let Some(lib) = &s.library {
                    let cols = lib.custom_columns.clone();
                    s.tools.bulk.sync_custom_columns(&cols);
                }
                s.tools.bulk.tab = BulkTab::Custom;
            },
        ))
        .child(chip_button(
            "bulk-tab-sr",
            "Search & replace",
            bulk.tab == BulkTab::SearchReplace,
            p,
            ready,
            |s, _| s.tools.bulk.tab = BulkTab::SearchReplace,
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
                .child(badge(
                    scope_label,
                    p.secondary_container,
                    p.on_secondary_container,
                )),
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
            let mut rating_row = row().w_full().gap(5.).center_y().flex_wrap();
            rating_row = rating_row.child(chip_button(
                "bulk-rating-keep",
                "Keep",
                bulk.rating.is_none(),
                p,
                ready,
                |s, _| s.tools.bulk.rating = None,
            ));
            rating_row = rating_row.child(chip_button(
                "bulk-rating-0",
                "Clear",
                bulk.rating == Some(0),
                p,
                ready,
                |s, _| s.tools.bulk.rating = Some(0),
            ));
            for star in 1..=5u8 {
                rating_row = rating_row.child(chip_button(
                    &format!("bulk-rating-{star}"),
                    &"★".repeat(usize::from(star)),
                    bulk.rating == Some(star),
                    p,
                    ready,
                    move |s, _| s.tools.bulk.rating = Some(star),
                ));
            }

            let mut case_row = row().w_full().gap(5.).flex_wrap();
            for (id, label, value) in [
                ("none", "Keep case", None),
                ("title", "Title Case", Some(TitleCase::Title)),
                ("sentence", "Sentence case", Some(TitleCase::Sentence)),
                ("upper", "UPPER", Some(TitleCase::Upper)),
                ("lower", "lower", Some(TitleCase::Lower)),
            ] {
                case_row = case_row.child(chip_button(
                    &format!("bulk-case-{id}"),
                    label,
                    bulk.title_case == value,
                    p,
                    ready,
                    move |s, _| s.tools.bulk.title_case = value,
                ));
            }

            let mut cover_row = row().w_full().gap(5.).flex_wrap();
            for (id, label, value) in [
                ("keep", "Keep covers", None),
                ("generate", "Generate covers", Some(CoverAction::Generate)),
                ("ebook", "From ebook", Some(CoverAction::FromEbook)),
                ("trim", "Trim borders", Some(CoverAction::Trim)),
                ("remove", "Remove covers", Some(CoverAction::Remove)),
            ] {
                cover_row = cover_row.child(chip_button(
                    &format!("bulk-cover-{id}"),
                    label,
                    bulk.cover == value,
                    p,
                    ready,
                    move |s, _| s.tools.bulk.cover = value,
                ));
            }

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
                                "authors",
                                "Authors (separate with &)",
                                "Leave blank to keep existing",
                                &bulk.authors,
                                |s| &mut s.tools.bulk.authors,
                                p,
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
                                "publisher",
                                "Publisher",
                                "Pick or enter publisher",
                                &bulk.publisher,
                                |s| &mut s.tools.bulk.publisher,
                                p,
                            )
                            .grow(1.),
                        )
                        .child(
                            bulk_field_with_picker(
                                s,
                                "series",
                                "Series",
                                "Pick or enter series",
                                &bulk.series,
                                |s| &mut s.tools.bulk.series,
                                p,
                            )
                            .grow(1.),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .flex_wrap()
                        .child(chip_button(
                            "bulk-autonumber-series",
                            if bulk.auto_number_series {
                                "Auto-number series: On"
                            } else {
                                "Auto-number series: Off"
                            },
                            bulk.auto_number_series,
                            p,
                            ready && !bulk.clear_series,
                            |s, _| {
                                s.tools.bulk.auto_number_series = !s.tools.bulk.auto_number_series
                            },
                        ))
                        .child(chip_button(
                            "bulk-auto-author-sort",
                            if bulk.auto_author_sort {
                                "Auto-set author sort: On"
                            } else {
                                "Auto-set author sort: Off"
                            },
                            bulk.auto_author_sort,
                            p,
                            ready,
                            |s, _| s.tools.bulk.auto_author_sort = !s.tools.bulk.auto_author_sort,
                        ))
                        .child(chip_button(
                            "bulk-auto-title-sort",
                            if bulk.auto_title_sort {
                                "Auto-set title sort: On"
                            } else {
                                "Auto-set title sort: Off"
                            },
                            bulk.auto_title_sort,
                            p,
                            ready,
                            |s, _| s.tools.bulk.auto_title_sort = !s.tools.bulk.auto_title_sort,
                        ))
                        .child(chip_button(
                            "bulk-swap-title-author",
                            if bulk.swap_title_author {
                                "Swap title & author: On"
                            } else {
                                "Swap title & author: Off"
                            },
                            bulk.swap_title_author,
                            p,
                            ready,
                            |s, _| {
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
                                "add_tags",
                                "Add tags (comma-separated)",
                                "e.g. Favorites, Read",
                                &bulk.add_tags,
                                |s| &mut s.tools.bulk.add_tags,
                                p,
                            )
                            .grow(1.),
                        )
                        .child(
                            bulk_field_with_picker(
                                s,
                                "remove_tags",
                                "Remove tags (comma-separated)",
                                "e.g. Draft, Unread",
                                &bulk.remove_tags,
                                |s| &mut s.tools.bulk.remove_tags,
                                p,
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
                                "languages",
                                "Languages",
                                "e.g. eng, fra",
                                &bulk.languages,
                                |s| &mut s.tools.bulk.languages,
                                p,
                            )
                            .grow(1.),
                        )
                        .child(labeled_input(
                            "bulk-input-pubdate",
                            "Publication date",
                            "YYYY-MM-DD",
                            &bulk.pubdate,
                            p,
                            ready && !bulk.clear_pubdate,
                            |s| &mut s.tools.bulk.pubdate,
                        )),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Clear existing fields", p))
                        .child(
                            row()
                                .w_full()
                                .gap(6.)
                                .flex_wrap()
                                .child(chip_button(
                                    "bulk-clear-series",
                                    "Clear series",
                                    bulk.clear_series,
                                    p,
                                    ready,
                                    |s, _| s.tools.bulk.clear_series = !s.tools.bulk.clear_series,
                                ))
                                .child(chip_button(
                                    "bulk-clear-publisher",
                                    "Clear publisher",
                                    bulk.clear_publisher,
                                    p,
                                    ready,
                                    |s, _| {
                                        s.tools.bulk.clear_publisher = !s.tools.bulk.clear_publisher
                                    },
                                ))
                                .child(chip_button(
                                    "bulk-clear-tags",
                                    "Clear tags",
                                    bulk.clear_tags,
                                    p,
                                    ready,
                                    |s, _| s.tools.bulk.clear_tags = !s.tools.bulk.clear_tags,
                                ))
                                .child(chip_button(
                                    "bulk-clear-languages",
                                    "Clear languages",
                                    bulk.clear_languages,
                                    p,
                                    ready,
                                    |s, _| {
                                        s.tools.bulk.clear_languages = !s.tools.bulk.clear_languages
                                    },
                                ))
                                .child(chip_button(
                                    "bulk-clear-pubdate",
                                    "Clear pubdate",
                                    bulk.clear_pubdate,
                                    p,
                                    ready,
                                    |s, _| s.tools.bulk.clear_pubdate = !s.tools.bulk.clear_pubdate,
                                ))
                                .child(chip_button(
                                    "bulk-clear-comments",
                                    "Clear description",
                                    bulk.clear_comments,
                                    p,
                                    ready,
                                    |s, _| {
                                        s.tools.bulk.clear_comments = !s.tools.bulk.clear_comments
                                    },
                                )),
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
                        .filter(|c| c.kind != "composite")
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
                        .child(badge(
                            &col_info.kind,
                            p.surface_container_high,
                            p.on_surface_variant,
                        ))
                        .child(chip_button(
                            &format!("bulk-custom-clear-{key}"),
                            if clearing { "Clearing" } else { "Clear" },
                            clearing,
                            p,
                            ready,
                            move |s, _| {
                                if !s.tools.bulk.custom_clears.remove(&k_clear) {
                                    s.tools.bulk.custom_clears.insert(k_clear.clone());
                                }
                            },
                        ));
                    if col_info.kind == "datetime" && !clearing {
                        let k_today = key.clone();
                        hdr = hdr.child(chip_button(
                            &format!("bulk-custom-today-{key}"),
                            "Today",
                            false,
                            p,
                            ready,
                            move |s, _| {
                                s.tools.bulk.custom_values.insert(
                                    k_today.clone(),
                                    TextEdit::new(bindery_catalogue::local_today()),
                                );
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
                            let mut bool_row = row().gap(6.);
                            for (lbl, val) in [("Keep", ""), ("Yes", "true"), ("No", "false")] {
                                let k_set = key.clone();
                                bool_row = bool_row.child(chip_button(
                                    &format!("bulk-custom-bool-{key}-{lbl}"),
                                    lbl,
                                    cur == val,
                                    p,
                                    ready,
                                    move |s, _| {
                                        s.tools
                                            .bulk
                                            .custom_values
                                            .insert(k_set.clone(), TextEdit::new(val));
                                    },
                                ));
                            }
                            col_box = col_box.child(bool_row);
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
                                    chips = chips.child(chip_button(
                                        &format!("bulk-custom-pick-{key}-{i}"),
                                        &val,
                                        false,
                                        p,
                                        ready,
                                        move |s, _| {
                                            let cur = s
                                                .tools
                                                .bulk
                                                .custom_values
                                                .get(&k_pick)
                                                .map(|t| t.text.clone())
                                                .unwrap_or_default();
                                            let next = apply_completion_value(
                                                &k_pick, &cur, &v_pick, multi,
                                            );
                                            s.tools
                                                .bulk
                                                .custom_values
                                                .insert(k_pick.clone(), TextEdit::new(next));
                                        },
                                    ));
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
            let mut field_chips = row().w_full().gap(5.).flex_wrap();
            let mut dest_chips = row().w_full().gap(5.).flex_wrap().child(chip_button(
                "bulk-sr-dest-same",
                "Same as search",
                bulk.sr_dest.is_none(),
                p,
                ready,
                |s, _| {
                    s.tools.bulk.sr_dest = None;
                    s.tools.bulk.sr_preview.clear();
                },
            ));
            for (k, lbl) in &sr_fields {
                let k1 = k.clone();
                let k2 = k.clone();
                field_chips = field_chips.child(chip_button(
                    &format!("bulk-sr-field-{k}"),
                    lbl,
                    bulk.sr_field == *k,
                    p,
                    ready,
                    move |s, _| {
                        s.tools.bulk.sr_field = k1.clone();
                        s.tools.bulk.sr_preview.clear();
                    },
                ));
                dest_chips = dest_chips.child(chip_button(
                    &format!("bulk-sr-dest-{k}"),
                    lbl,
                    bulk.sr_dest.as_deref() == Some(k.as_str()),
                    p,
                    ready,
                    move |s, _| {
                        s.tools.bulk.sr_dest = Some(k2.clone());
                        s.tools.bulk.sr_preview.clear();
                    },
                ));
            }
            let mut mode_chips = row().w_full().gap(5.).flex_wrap();
            for (id, lbl, mode) in [
                ("replace", "Replace", ReplaceMode::Replace),
                ("prepend", "Prepend", ReplaceMode::Prepend),
                ("append", "Append", ReplaceMode::Append),
            ] {
                mode_chips = mode_chips.child(chip_button(
                    &format!("bulk-sr-mode-{id}"),
                    lbl,
                    bulk.sr_mode == mode,
                    p,
                    ready,
                    move |s, _| {
                        s.tools.bulk.sr_mode = mode;
                        s.tools.bulk.sr_preview.clear();
                    },
                ));
            }
            tab_body = tab_body
                .child(muted(
                    "Search and replace text (literal or regular expression) in place or into another destination field.",
                    p,
                ))
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Search field", p))
                        .child(field_chips),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Destination field", p))
                        .child(dest_chips),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Write mode", p))
                        .child(mode_chips),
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
                        .gap(8.)
                        .center_y()
                        .child(chip_button(
                            "bulk-sr-regex",
                            if bulk.sr_regex {
                                "Regular expression: On"
                            } else {
                                "Regular expression: Off"
                            },
                            bulk.sr_regex,
                            p,
                            ready,
                            |s, _| s.tools.bulk.sr_regex = !s.tools.bulk.sr_regex,
                        ))
                        .child(chip_button(
                            "bulk-sr-case",
                            if bulk.sr_case_sensitive {
                                "Case sensitive: On"
                            } else {
                                "Case sensitive: Off"
                            },
                            bulk.sr_case_sensitive,
                            p,
                            ready,
                            |s, _| {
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
