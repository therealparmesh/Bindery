//! Rich bulk metadata editor matching stock calibre's MetadataBulkDialog
//! (Basic metadata tab + Search & replace tab with live preview).
use crate::{
    State, Update,
    metadata::rank_completions,
    theme::Palette,
    ui::{
        badge, button, card, chip_button, elevated_card, field_label, filled_button, heading,
        muted, section, subtle_divider, text_field, tonal_button,
    },
};
use calibre_catalogue::bulk::{self, BulkEdit, CoverAction, SearchReplace, TitleCase};
use rune::{El, TextEdit, col, row};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BulkTab {
    #[default]
    Basic,
    SearchReplace,
}

pub(crate) struct BulkState {
    pub(crate) tab: BulkTab,
    pub(crate) authors: TextEdit,
    pub(crate) author_sort: TextEdit,
    pub(crate) publisher: TextEdit,
    pub(crate) series: TextEdit,
    pub(crate) auto_number_series: bool,
    pub(crate) rating: Option<u8>,
    pub(crate) languages: TextEdit,
    pub(crate) pubdate: TextEdit,
    pub(crate) add_tags: TextEdit,
    pub(crate) remove_tags: TextEdit,
    pub(crate) clear_tags: bool,
    pub(crate) swap_title_author: bool,
    pub(crate) title_case: Option<TitleCase>,
    pub(crate) cover: Option<CoverAction>,
    pub(crate) custom_field: TextEdit,
    pub(crate) custom_value: TextEdit,
    pub(crate) picker_field: Option<String>,
    // Search & replace
    pub(crate) sr_field: String,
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
            publisher: TextEdit::new(""),
            series: TextEdit::new(""),
            auto_number_series: false,
            rating: None,
            languages: TextEdit::new(""),
            pubdate: TextEdit::new(""),
            add_tags: TextEdit::new(""),
            remove_tags: TextEdit::new(""),
            clear_tags: false,
            swap_title_author: false,
            title_case: None,
            cover: None,
            custom_field: TextEdit::new(""),
            custom_value: TextEdit::new(""),
            picker_field: None,
            sr_field: "title".into(),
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
        }
        if let Some(v) = non_empty(&self.publisher) {
            summary.push(format!("publisher → {v}"));
            spec.publisher = Some(v);
        }
        if let Some(v) = non_empty(&self.series) {
            if self.auto_number_series {
                summary.push(format!("series → {v} (auto-numbered)"));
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
        if let Some(v) = non_empty(&self.languages) {
            summary.push(format!("languages → {v}"));
            spec.languages = Some(v);
        }
        if let Some(v) = non_empty(&self.pubdate) {
            summary.push(format!("pubdate → {v}"));
            spec.pubdate = Some(v);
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
            });
            spec.cover = Some(cover);
        }
        if let Some(cf) = non_empty(&self.custom_field) {
            let key = if cf.starts_with('#') {
                cf
            } else {
                format!("#{cf}")
            };
            let val = self.custom_value.text.clone();
            summary.push(format!("{key} → “{val}”"));
            spec.custom = BTreeMap::from([(key, val)]);
        }
        if !self.sr_search.text.is_empty() {
            let sr = SearchReplace {
                field: self.sr_field.clone(),
                search: self.sr_search.text.clone(),
                replace: self.sr_replace.text.clone(),
                regex: self.sr_regex,
                case_sensitive: self.sr_case_sensitive,
            };
            summary.push(format!(
                "replace “{}” → “{}” in {}",
                sr.search, sr.replace, sr.field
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
    let lib = s.library.as_ref();
    let values = lib
        .map(|l| {
            l.completion_values(if key == "add_tags" || key == "remove_tags" {
                "tags"
            } else {
                key
            })
        })
        .unwrap_or_default();
    let open = s.tools.bulk.picker_field.as_deref() == Some(key);

    let mut hdr = row()
        .w_full()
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
        ));

    if open && !values.is_empty() {
        let query = if key == "add_tags" || key == "remove_tags" || key == "languages" {
            edit.text.rsplit(',').next().unwrap_or_default().trim()
        } else if key == "authors" {
            edit.text.rsplit('&').next().unwrap_or_default().trim()
        } else {
            edit.text.trim()
        };
        let ranked = rank_completions(&values, &[], query, 20);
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
                        let target = accessor(s);
                        if key == "add_tags" || key == "remove_tags" || key == "languages" {
                            let mut parts: Vec<String> = target
                                .text
                                .split(',')
                                .map(str::trim)
                                .filter(|t| !t.is_empty())
                                .map(str::to_owned)
                                .collect();
                            if !parts.iter().any(|t| t.eq_ignore_ascii_case(&picked)) {
                                parts.push(picked.clone());
                            }
                            *target = TextEdit::new(parts.join(", "));
                        } else if key == "authors" {
                            let mut parts: Vec<String> = target
                                .text
                                .split('&')
                                .map(str::trim)
                                .filter(|t| !t.is_empty())
                                .map(str::to_owned)
                                .collect();
                            if !parts.iter().any(|t| t.eq_ignore_ascii_case(&picked)) {
                                parts.push(picked.clone());
                            }
                            *target = TextEdit::new(parts.join(" & "));
                        } else {
                            *target = TextEdit::new(picked.clone());
                            s.tools.bulk.picker_field = None;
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

    let tabs = row()
        .w_full()
        .gap(6.)
        .child(chip_button(
            "bulk-tab-basic",
            "Basic metadata",
            bulk.tab == BulkTab::Basic,
            p,
            ready,
            |s, _| s.tools.bulk.tab = BulkTab::Basic,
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

            let case_row = row()
                .w_full()
                .gap(5.)
                .flex_wrap()
                .child(chip_button(
                    "bulk-case-none",
                    "Keep case",
                    bulk.title_case.is_none(),
                    p,
                    ready,
                    |s, _| s.tools.bulk.title_case = None,
                ))
                .child(chip_button(
                    "bulk-case-title",
                    "Title Case",
                    bulk.title_case == Some(TitleCase::Title),
                    p,
                    ready,
                    |s, _| s.tools.bulk.title_case = Some(TitleCase::Title),
                ))
                .child(chip_button(
                    "bulk-case-sentence",
                    "Sentence case",
                    bulk.title_case == Some(TitleCase::Sentence),
                    p,
                    ready,
                    |s, _| s.tools.bulk.title_case = Some(TitleCase::Sentence),
                ))
                .child(chip_button(
                    "bulk-case-upper",
                    "UPPER",
                    bulk.title_case == Some(TitleCase::Upper),
                    p,
                    ready,
                    |s, _| s.tools.bulk.title_case = Some(TitleCase::Upper),
                ))
                .child(chip_button(
                    "bulk-case-lower",
                    "lower",
                    bulk.title_case == Some(TitleCase::Lower),
                    p,
                    ready,
                    |s, _| s.tools.bulk.title_case = Some(TitleCase::Lower),
                ));

            let cover_row = row()
                .w_full()
                .gap(5.)
                .flex_wrap()
                .child(chip_button(
                    "bulk-cover-keep",
                    "Keep covers",
                    bulk.cover.is_none(),
                    p,
                    ready,
                    |s, _| s.tools.bulk.cover = None,
                ))
                .child(chip_button(
                    "bulk-cover-generate",
                    "Generate covers",
                    bulk.cover == Some(CoverAction::Generate),
                    p,
                    ready,
                    |s, _| s.tools.bulk.cover = Some(CoverAction::Generate),
                ))
                .child(chip_button(
                    "bulk-cover-remove",
                    "Remove covers",
                    bulk.cover == Some(CoverAction::Remove),
                    p,
                    ready,
                    |s, _| s.tools.bulk.cover = Some(CoverAction::Remove),
                ));

            content = content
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
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Author sort", p))
                                .child(text_field(
                                    &bulk.author_sort,
                                    "bulk-input-author-sort",
                                    "Author sort",
                                    "Leave blank to keep",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.author_sort,
                                ))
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
                        .gap(8.)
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
                            ready,
                            |s, _| {
                                s.tools.bulk.auto_number_series = !s.tools.bulk.auto_number_series
                            },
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
                        ))
                        .child(chip_button(
                            "bulk-clear-tags",
                            if bulk.clear_tags {
                                "Remove all existing tags: On"
                            } else {
                                "Remove all existing tags: Off"
                            },
                            bulk.clear_tags,
                            p,
                            ready,
                            |s, _| s.tools.bulk.clear_tags = !s.tools.bulk.clear_tags,
                        )),
                )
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
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Publication date", p))
                                .child(text_field(
                                    &bulk.pubdate,
                                    "bulk-input-pubdate",
                                    "Publication date",
                                    "YYYY-MM-DD",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.pubdate,
                                ))
                                .grow(1.),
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
                )
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Custom column (e.g. #shelf)", p))
                                .child(text_field(
                                    &bulk.custom_field,
                                    "bulk-input-custom-field",
                                    "Custom column",
                                    "#lookup_name",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.custom_field,
                                ))
                                .grow(1.),
                        )
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Custom column value", p))
                                .child(text_field(
                                    &bulk.custom_value,
                                    "bulk-input-custom-value",
                                    "Custom column value",
                                    "Value",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.custom_value,
                                ))
                                .grow(1.),
                        ),
                );
        }
        BulkTab::SearchReplace => {
            let sr_fields = [
                ("title", "Title"),
                ("authors", "Authors"),
                ("series", "Series"),
                ("publisher", "Publisher"),
                ("tags", "Tags"),
                ("comments", "Description"),
            ];
            let mut field_chips = row().w_full().gap(5.).flex_wrap();
            for (k, lbl) in sr_fields {
                field_chips = field_chips.child(chip_button(
                    &format!("bulk-sr-field-{k}"),
                    lbl,
                    bulk.sr_field == k,
                    p,
                    ready,
                    move |s, _| {
                        s.tools.bulk.sr_field = k.to_owned();
                        s.tools.bulk.sr_preview.clear();
                    },
                ));
            }
            content = content
                .child(muted(
                    "Search and replace text (literal or regular expression) across the chosen field.",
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
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Search for", p))
                                .child(text_field(
                                    &bulk.sr_search,
                                    "bulk-sr-search",
                                    "Search for",
                                    "Pattern or text",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.sr_search,
                                ))
                                .grow(1.),
                        )
                        .child(
                            col()
                                .w_full()
                                .gap(4.)
                                .child(field_label("Replace with", p))
                                .child(text_field(
                                    &bulk.sr_replace,
                                    "bulk-sr-replace",
                                    "Replace with",
                                    "Replacement text",
                                    p,
                                    ready,
                                    |s: &mut State| &mut s.tools.bulk.sr_replace,
                                ))
                                .grow(1.),
                        ),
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
                content = content.child(prev);
            }
        }
    }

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
