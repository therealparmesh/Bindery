//! Bulk Metadata Edit tab views (Basic, Custom, Search & Replace, and Transform rules).
use super::*;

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
    let default_combo = rune_kit::ComboboxState::default();
    let combo_state = if ready {
        s.tools.bulk.pick_combos.get(key).unwrap_or(&default_combo)
    } else {
        &default_combo
    };
    if let Some(picker) = theme::pick_value_combobox(
        theme::PickComboboxSpec {
            combo_key: format!("bulk-combo-{key}"),
            trigger_key: format!("bulk-pick-toggle-{key}"),
            label: format!("Pick {label}"),
            search_placeholder: format!("Filter {label}…"),
            current: None,
            disabled: !ready,
            p,
        },
        &values,
        combo_state,
        move |s: &mut State| s.tools.bulk.pick_combos.entry(key.to_owned()).or_default(),
        move |s: &mut State, picked: &str, _| {
            let current = accessor(s).text.clone();
            let updated = merge_field_value(completion_key, &current, picked, false, false, false);
            *accessor(s) = TextEdit::new(updated);
            if !multi && s.tools.bulk.focused_field.as_deref() == Some(key) {
                s.tools.bulk.focused_field = None;
            }
        },
        overlays,
    ) {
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
        if let Some(tray) = theme::suggestion_chips_panel(
            format!("bulk-tray-{key}"),
            &format!("bulk-pick-{key}"),
            None,
            ranked,
            p,
            ready,
            move |s, picked| {
                let current = accessor(s).text.clone();
                let updated =
                    merge_field_value(completion_key, &current, picked, false, false, true);
                *accessor(s) = TextEdit::new(updated);
                if !multi && s.tools.bulk.focused_field.as_deref() == Some(key) {
                    s.tools.bulk.focused_field = None;
                }
            },
        ) {
            box_col = box_col.child(tray);
        }
    }
    box_col
}

fn paired_labeled_field(label: &str, control: El, p: Palette) -> El {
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
}

fn basic_series_numbering_row(bulk: &BulkState, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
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
                        .placeholder("Auto (next)")
                        .min(0.0)
                        .allow_empty(true)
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
                        .placeholder("Auto (1)")
                        .min(0.0)
                        .allow_empty(true)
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
        )
}

fn basic_clear_fields_drawer(bulk: &BulkState, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    struct ClearField {
        key: &'static str,
        label: &'static str,
        checked: bool,
        toggle: fn(&mut BulkState),
    }
    let clear_items = [
        ClearField {
            key: "bulk-clear-series",
            label: "Clear series",
            checked: bulk.clear_series,
            toggle: |b| {
                b.clear_series = !b.clear_series;
                if b.clear_series {
                    b.close_field_picker("series");
                }
            },
        },
        ClearField {
            key: "bulk-clear-publisher",
            label: "Clear publisher",
            checked: bulk.clear_publisher,
            toggle: |b| {
                b.clear_publisher = !b.clear_publisher;
                if b.clear_publisher {
                    b.close_field_picker("publisher");
                }
            },
        },
        ClearField {
            key: "bulk-clear-tags",
            label: "Clear tags",
            checked: bulk.clear_tags,
            toggle: |b| {
                b.clear_tags = !b.clear_tags;
                if b.clear_tags {
                    b.close_field_picker("remove_tags");
                }
            },
        },
        ClearField {
            key: "bulk-clear-languages",
            label: "Clear languages",
            checked: bulk.clear_languages,
            toggle: |b| {
                b.clear_languages = !b.clear_languages;
                if b.clear_languages {
                    b.close_field_picker("languages");
                }
            },
        },
        ClearField {
            key: "bulk-clear-pubdate",
            label: "Clear publication date",
            checked: bulk.clear_pubdate,
            toggle: |b| {
                b.clear_pubdate = !b.clear_pubdate;
                if b.clear_pubdate {
                    b.pubdate_field.close_picker();
                }
            },
        },
        ClearField {
            key: "bulk-clear-timestamp",
            label: "Clear date added",
            checked: bulk.clear_timestamp,
            toggle: |b| {
                b.clear_timestamp = !b.clear_timestamp;
                if b.clear_timestamp {
                    b.timestamp_field.close_picker();
                }
            },
        },
        ClearField {
            key: "bulk-clear-comments",
            label: "Clear description",
            checked: bulk.clear_comments,
            toggle: |b| {
                b.clear_comments = !b.clear_comments;
            },
        },
    ];
    let clear_count = clear_items.iter().filter(|item| item.checked).count();
    let clear_label = if clear_count > 0 {
        format!("Clear existing fields ({clear_count})")
    } else {
        "Clear existing fields".to_owned()
    };
    let mut clear_row = row().w_full().gap(12.).flex_wrap();
    for item in clear_items {
        let toggle = item.toggle;
        clear_row = clear_row.child(
            rune_kit::Checkbox::new(item.checked)
                .label(item.label)
                .disabled(!ready)
                .on_toggle(move |s: &mut State| toggle(&mut s.tools.bulk))
                .build(kit)
                .key(item.key),
        );
    }
    let clear_drawer = theme::inset_panel(p).child(clear_row);
    Collapsible::new(clear_label, bulk.clear_fields_open)
        .arrow_always()
        .disabled(!ready)
        .on_toggle(|s: &mut State| s.tools.bulk.clear_fields_open = !s.tools.bulk.clear_fields_open)
        .child(clear_drawer)
        .build(kit)
        .key("toggle-bulk-clear-fields")
}

pub(super) fn reorder_list_item<T>(
    items: &mut [T],
    idx: usize,
    delta: isize,
) -> Option<(usize, usize)> {
    let target = idx.checked_add_signed(delta)?;
    if idx < items.len() && target < items.len() && idx != target {
        items.swap(idx, target);
        Some((idx, target))
    } else {
        None
    }
}

pub(super) fn remove_list_item<T>(items: &mut Vec<T>, idx: usize) -> bool {
    if idx < items.len() {
        items.remove(idx);
        true
    } else {
        false
    }
}

fn sr_case_select_options(
    none_id: &'static str,
    none_label: &'static str,
) -> [rune_kit::SelectOption; 5] {
    [
        rune_kit::SelectOption::new(none_id, none_label),
        rune_kit::SelectOption::new("title", "Title case"),
        rune_kit::SelectOption::new("sentence", "Capitalize"),
        rune_kit::SelectOption::new("upper", "Upper case"),
        rune_kit::SelectOption::new("lower", "Lower case"),
    ]
}

fn title_case_select_options(
    none_id: &'static str,
    none_label: &'static str,
) -> [rune_kit::SelectOption; 6] {
    [
        rune_kit::SelectOption::new(none_id, none_label),
        rune_kit::SelectOption::new("title", "Title case"),
        rune_kit::SelectOption::new("sentence", "Capitalize"),
        rune_kit::SelectOption::new("upper", "Upper case"),
        rune_kit::SelectOption::new("lower", "Lower case"),
        rune_kit::SelectOption::new("swap", "Swap case"),
    ]
}

fn title_case_option_id(none_id: &'static str, func: Option<TitleCase>) -> &'static str {
    match func {
        None => none_id,
        Some(TitleCase::Title) => "title",
        Some(TitleCase::Sentence) => "sentence",
        Some(TitleCase::Upper) => "upper",
        Some(TitleCase::Lower) => "lower",
        Some(TitleCase::SwapCase) => "swap",
    }
}

fn parse_title_case_option(picked: &str) -> Option<TitleCase> {
    match picked {
        "title" => Some(TitleCase::Title),
        "sentence" => Some(TitleCase::Sentence),
        "upper" => Some(TitleCase::Upper),
        "lower" => Some(TitleCase::Lower),
        "swap" => Some(TitleCase::SwapCase),
        _ => None,
    }
}

fn basic_case_and_cover_row(
    bulk: &BulkState,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    let case_options = title_case_select_options("keep", "Keep case");
    let case_current = title_case_option_id("keep", bulk.title_case);
    let case_row = row().child(theme::field_select(
        theme::FieldSelectSpec {
            key: "bulk-case".into(),
            label: "Change title case".into(),
            current: Some(case_current),
            width: Some(200.),
            disabled: !ready,
            p,
        },
        case_options,
        bulk.case_select,
        |s: &mut State| &mut s.tools.bulk.case_select,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.title_case = parse_title_case_option(picked);
        },
        overlays,
    ));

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
    let cover_row = row().child(theme::field_select(
        theme::FieldSelectSpec {
            key: "bulk-cover".into(),
            label: "Cover action".into(),
            current: Some(cover_current),
            width: Some(200.),
            disabled: !ready,
            p,
        },
        cover_options,
        bulk.cover_select,
        |s: &mut State| &mut s.tools.bulk.cover_select,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.cover = match picked {
                "generate" => Some(CoverAction::Generate),
                "extract" => Some(CoverAction::FromEbook),
                "trim" => Some(CoverAction::Trim),
                "remove" => Some(CoverAction::Remove),
                _ => None,
            };
        },
        overlays,
    ));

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
        .child(Field::new().label("Covers").control(cover_row).build(kit))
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
    let rating_row = row().child(theme::rating_segmented(
        "bulk-rating",
        "Bulk rating",
        true,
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

    let pubdate_picker = theme::date_field(
        &bulk.pubdate_field,
        "bulk-input-pubdate",
        "Publication date",
        ready && !bulk.clear_pubdate,
        |s: &mut State| &mut s.tools.bulk.pubdate_field,
    )
    .build(kit, overlays);
    let timestamp_picker = theme::date_field(
        &bulk.timestamp_field,
        "bulk-input-timestamp",
        "Date added",
        ready && !bulk.clear_timestamp,
        |s: &mut State| &mut s.tools.bulk.timestamp_field,
    )
    .build(kit, overlays);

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
                .child(paired_labeled_field(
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
                    p,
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
        tab_body = tab_body.child(basic_series_numbering_row(bulk, p, ready));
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
                .child(paired_labeled_field("Publication date", pubdate_picker, p)),
        )
        .child(
            row()
                .key("bulk-timestamp-row")
                .w_full()
                .gap(12.)
                .child(paired_labeled_field("Date added", timestamp_picker, p)),
        )
        .child(
            Field::new()
                .label("Description")
                .control(theme::prose_field(
                    &bulk.comments,
                    "bulk-input-comments",
                    "Description",
                    p,
                    ready && !bulk.clear_comments,
                    |s| &mut s.tools.bulk.comments,
                ))
                .build(kit)
                .key("bulk-comments-col"),
        )
        .child(basic_clear_fields_drawer(bulk, p, ready))
        .child(
            Field::new()
                .label("Rating")
                .control(rating_row)
                .build(kit)
                .key("bulk-rating-col"),
        )
        .child(basic_case_and_cover_row(bulk, p, ready, overlays))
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
                if bulk.custom_half_star_ratings.contains(&key) || theme::is_odd_half_star(raw) {
                    let options = theme::half_star_rating_options(true);
                    let sel_state = bulk.custom_selects.get(&key).unwrap_or(&s.scratch_select);
                    let k_open = key.clone();
                    let k_set = key.clone();
                    col_box = col_box.child(theme::field_select(
                        theme::FieldSelectSpec {
                            key: format!("bulk-custom-rating-{key}"),
                            label: col_info.name,
                            current: Some(raw),
                            width: Some(160.),
                            disabled: !ready,
                            p,
                        },
                        options,
                        *sel_state,
                        move |s: &mut State| {
                            s.tools
                                .bulk
                                .custom_selects
                                .entry(k_open.clone())
                                .or_default()
                        },
                        move |s: &mut State, val: &str, _| {
                            s.tools
                                .bulk
                                .custom_values
                                .insert(k_set.clone(), TextEdit::new(val));
                        },
                        overlays,
                    ));
                } else {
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
                    col_box = col_box.child(row().child(theme::rating_segmented(
                        format!("bulk-custom-rating-{key}"),
                        &col_info.name,
                        true,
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
                }
            } else if col_info.kind == "enumeration" {
                let options =
                    theme::enum_select_options(&col_info.enum_values, &te.text, "Keep existing");
                let sel_state = bulk.custom_selects.get(&key).unwrap_or(&s.scratch_select);
                let k_open = key.clone();
                let k_set = key.clone();
                col_box = col_box.child(theme::field_select(
                    theme::FieldSelectSpec {
                        key: format!("bulk-custom-enum-{key}"),
                        label: col_info.name,
                        current: Some(te.text.as_str()),
                        width: None,
                        disabled: !ready,
                        p,
                    },
                    options,
                    *sel_state,
                    move |s: &mut State| {
                        s.tools
                            .bulk
                            .custom_selects
                            .entry(k_open.clone())
                            .or_default()
                    },
                    move |s: &mut State, val: &str, _| {
                        s.tools
                            .bulk
                            .custom_values
                            .insert(k_set.clone(), TextEdit::new(val));
                    },
                    overlays,
                ));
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
                                    let next = merge_field_value(
                                        &k_pick, &cur, &v_pick, multi, is_names, false,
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

fn sr_presets_panel(bulk: &BulkState, p: Palette, ready: bool, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let preset_options: Vec<rune_kit::ComboboxOption> = bulk
        .sr_saved_queries
        .iter()
        .map(|q| rune_kit::ComboboxOption::new(q.name.clone(), q.name.clone()))
        .collect();
    let preset_picker = theme::field_combobox(
        theme::FieldComboboxSpec {
            key: "bulk-sr-preset",
            label: "Saved preset",
            current_id: bulk.sr_selected_preset.as_deref(),
            current_label: bulk.sr_selected_preset.as_deref(),
            placeholder: if preset_options.is_empty() {
                "No saved presets"
            } else {
                "Load preset…"
            },
            search_placeholder: "Filter presets…".into(),
            width: None,
            disabled: !ready || preset_options.is_empty(),
            p,
        },
        &preset_options,
        &bulk.sr_preset_combo,
        |s: &mut State| &mut s.tools.bulk.sr_preset_combo,
        |s: &mut State, picked: &str, _| {
            s.load_sr_preset(picked);
        },
        overlays,
    );

    theme::inset_panel(p)
        .key("bulk-sr-presets-panel")
        .gap(8.)
        .child(section("Saved presets", p))
        .child(
            row()
                .w_full()
                .gap(8.)
                .flex_wrap()
                .center_y()
                .child(col().grow(1.).min_w(160.).child(preset_picker))
                .child(tonal_button(
                    "bulk-sr-preset-append",
                    "Add preset to sequence",
                    p,
                    ready && bulk.sr_selected_preset.is_some(),
                    |s, _| s.append_selected_sr_preset(),
                ))
                .child(button(
                    "bulk-sr-preset-delete",
                    "Delete",
                    p,
                    ready && bulk.sr_selected_preset.is_some(),
                    |s, _| s.delete_sr_preset(),
                )),
        )
        .child(
            row()
                .w_full()
                .gap(8.)
                .flex_wrap()
                .center_y()
                .child(
                    theme::text_input_control(
                        &bulk.sr_preset_name,
                        "Preset name",
                        "Save current settings as preset…",
                        p,
                        ready,
                        |s| &mut s.tools.bulk.sr_preset_name,
                    )
                    .build(kit)
                    .key("bulk-sr-preset-name")
                    .grow(1.)
                    .min_w(160.),
                )
                .child(button(
                    "bulk-sr-preset-save",
                    "Save preset",
                    p,
                    ready
                        && !bulk.sr_preset_name.text.trim().is_empty()
                        && bulk.has_active_sr_input(),
                    |s, _| s.save_sr_preset(),
                )),
        )
}

fn sr_fields_row(
    bulk: &BulkState,
    src_fields: &[(String, String)],
    dest_fields: &[(String, String)],
    is_readonly_src: bool,
    p: Palette,
    ready: bool,
    overlays: &mut Vec<El>,
) -> (El, bool, bool) {
    let kit = theme::kit_ref(p);
    let mut field_options = Vec::with_capacity(src_fields.len() + 1);
    for (k, lbl) in src_fields {
        field_options.push(rune_kit::ComboboxOption::new(k.clone(), lbl.clone()));
    }
    field_options.push(rune_kit::ComboboxOption::new(
        SR_TEMPLATE_FIELD,
        "Template ({template})",
    ));

    let mut dest_options = Vec::with_capacity(dest_fields.len() + 1);
    if !is_readonly_src {
        dest_options.push(rune_kit::ComboboxOption::new("__same__", "Same as search"));
    }
    for (k, lbl) in dest_fields {
        dest_options.push(rune_kit::ComboboxOption::new(k.clone(), lbl.clone()));
    }

    let field_current_label = field_options
        .iter()
        .find(|o| o.id == bulk.sr_field)
        .map(|o| o.label.as_str());
    let field_picker = theme::field_combobox(
        theme::FieldComboboxSpec {
            key: "bulk-sr-field",
            label: "Search field",
            current_id: Some(bulk.sr_field.as_str()),
            current_label: field_current_label,
            placeholder: "Choose field…",
            search_placeholder: "Filter fields…".into(),
            width: None,
            disabled: !ready,
            p,
        },
        &field_options,
        &bulk.sr_field_combo,
        |s: &mut State| &mut s.tools.bulk.sr_field_combo,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.sr_field = picked.to_owned();
            let readonly_src = picked == SR_TEMPLATE_FIELD
                || s.library.as_ref().is_some_and(|l| {
                    l.custom_columns
                        .iter()
                        .any(|c| c.key == picked && !c.editable)
                });
            if readonly_src && s.tools.bulk.sr_dest.as_deref().is_none_or(|d| d == picked) {
                s.tools.bulk.sr_dest = Some("title".into());
            }
            s.tools.bulk.clear_sr_preview();
        },
        overlays,
    );

    let dest_current = if is_readonly_src {
        bulk.sr_dest
            .as_deref()
            .filter(|d| !d.is_empty() && *d != SR_TEMPLATE_FIELD)
            .unwrap_or("title")
    } else {
        bulk.sr_dest.as_deref().unwrap_or("__same__")
    };
    let dest_current_label = dest_options
        .iter()
        .find(|o| o.id == dest_current)
        .map(|o| o.label.as_str());
    let dest_picker = theme::field_combobox(
        theme::FieldComboboxSpec {
            key: "bulk-sr-dest",
            label: "Destination field",
            current_id: Some(dest_current),
            current_label: dest_current_label,
            placeholder: "Choose destination…",
            search_placeholder: "Filter destination…".into(),
            width: None,
            disabled: !ready,
            p,
        },
        &dest_options,
        &bulk.sr_dest_combo,
        |s: &mut State| &mut s.tools.bulk.sr_dest_combo,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.sr_dest = if picked == "__same__" {
                None
            } else {
                Some(picked.to_owned())
            };
            s.tools.bulk.clear_sr_preview();
        },
        overlays,
    );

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
            s.tools.bulk.clear_sr_preview();
        },
    ));

    let effective_dest = if is_readonly_src {
        dest_current
    } else {
        bulk.sr_dest.as_deref().unwrap_or(bulk.sr_field.as_str())
    };
    let show_src_ident = bulk.sr_field == "identifiers";
    let show_dst_ident = effective_dest == "identifiers";
    let fields_row = row()
        .key("bulk-sr-fields-row")
        .w_full()
        .gap(12.)
        .flex_wrap()
        .child(
            Field::new()
                .label("Search field")
                .control(field_picker)
                .build(kit)
                .grow(1.)
                .min_w(160.),
        )
        .child(
            Field::new()
                .label("Destination field")
                .control(dest_picker)
                .build(kit)
                .grow(1.)
                .min_w(160.),
        )
        .child(
            Field::new()
                .label("Write mode")
                .control(mode_ctrl)
                .build(kit),
        );
    (fields_row, show_src_ident, show_dst_ident)
}

fn sr_sequence_panel(
    bulk: &BulkState,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
    editing_step: Option<usize>,
    p: Palette,
    ready: bool,
) -> Option<El> {
    if bulk.sr_steps.is_empty() {
        return None;
    }
    let step_count = bulk.sr_steps.len();
    let mut seq = theme::inset_panel(p).key("bulk-sr-sequence").gap(8.).child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(
                section(&format!("Chained sequence ({step_count})"), p)
                    .grow(1.)
                    .min_w(0.),
            )
            .child(button(
                "bulk-sr-steps-clear",
                "Clear sequence",
                p,
                ready,
                |s, _| s.tools.bulk.clear_sr_steps(),
            )),
    );
    for (idx, step) in bulk.sr_steps.iter().enumerate() {
        let desc = format!("{}. {}", idx + 1, describe_sr_step(step, custom_cols));
        let is_editing = editing_step == Some(idx);
        let mut step_row = row()
            .key(format!("bulk-sr-step-row-{idx}"))
            .w_full()
            .center_y()
            .flex_wrap()
            .gap(8.)
            .child(
                muted(desc, p)
                    .key(format!("bulk-sr-step-desc-{idx}"))
                    .grow(1.)
                    .min_w(0.)
                    .wrap_anywhere(),
            );
        if is_editing {
            step_row = step_row.child(
                badge("Editing", BadgeTone::Subtle, p).key(format!("bulk-sr-step-editing-{idx}")),
            );
        }
        seq = seq.child(
            step_row.child(
                row()
                    .key(format!("bulk-sr-step-actions-{idx}"))
                    .gap(4.)
                    .child(button(
                        &format!("bulk-sr-step-up-{idx}"),
                        "↑",
                        p,
                        ready && idx > 0,
                        move |s, _| s.tools.bulk.move_sr_step(idx, -1),
                    ))
                    .child(button(
                        &format!("bulk-sr-step-down-{idx}"),
                        "↓",
                        p,
                        ready && idx + 1 < step_count,
                        move |s, _| s.tools.bulk.move_sr_step(idx, 1),
                    ))
                    .child(button(
                        &format!("bulk-sr-step-load-{idx}"),
                        "Edit",
                        p,
                        ready,
                        move |s, _| s.tools.bulk.edit_sr_step(idx),
                    ))
                    .child(button(
                        &format!("bulk-sr-step-del-{idx}"),
                        "Remove",
                        p,
                        ready,
                        move |s, _| s.tools.bulk.remove_sr_step(idx),
                    )),
            ),
        );
    }
    Some(seq)
}

fn sr_preview_panel(
    s: &State,
    bulk: &BulkState,
    custom_cols: &[bindery_catalogue::library::CustomColumnSummary],
    p: Palette,
) -> Option<El> {
    if !bulk.sr_step_preview.is_empty() {
        let mut prev = theme::inset_panel(p)
            .key("bulk-sr-preview-list")
            .gap(8.)
            .child(section("Multi-step preview", p));
        for (idx, (id, field, before, after)) in bulk.sr_step_preview.iter().enumerate() {
            let book_title = s
                .library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == *id))
                .map(|b| b.title.as_str())
                .unwrap_or("Untitled book");
            let field_label = bulk_field_display_name(field, custom_cols);
            let change = format!("{before}  →  {after}");
            prev = prev.child(
                col()
                    .key(format!("bulk-sr-step-prev-{idx}"))
                    .w_full()
                    .min_w(0.)
                    .gap(4.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.)
                            .child(title_sm(book_title, p).min_w(0.).truncate().grow(1.))
                            .child(badge(field_label, BadgeTone::Subtle, p)),
                    )
                    .child(muted(change, p).min_w(0.).wrap_anywhere()),
            );
        }
        return Some(prev);
    }
    if !bulk.sr_preview.is_empty() {
        let mut prev = theme::inset_panel(p)
            .key("bulk-sr-preview-list")
            .gap(8.)
            .child(section("Preview", p));
        for (idx, (id, before, after)) in bulk.sr_preview.iter().enumerate() {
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
                    .key(format!("bulk-sr-prev-{idx}"))
                    .w_full()
                    .min_w(0.)
                    .gap(4.)
                    .child(title_sm(book_title, p).min_w(0.).truncate())
                    .child(muted(change, p).min_w(0.).wrap_anywhere()),
            );
        }
        return Some(prev);
    }
    None
}

fn search_replace_tab_view(s: &State, has_targets: bool, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let custom_cols = s
        .library
        .as_ref()
        .map_or(&[][..], |l| l.custom_columns.as_slice());
    let mut src_fields: Vec<(String, String)> = SR_BUILTIN_FIELDS
        .iter()
        .map(|(k, l)| ((*k).to_owned(), (*l).to_owned()))
        .collect();
    let mut dest_fields = src_fields.clone();
    for c in custom_cols {
        if is_sr_source_custom(c) {
            src_fields.push((c.key.clone(), c.name.clone()));
        }
        if c.editable {
            dest_fields.push((c.key.clone(), c.name.clone()));
        }
    }

    let is_template_src = bulk.sr_field == SR_TEMPLATE_FIELD;
    let is_readonly_src = is_sr_readonly_source(&bulk.sr_field, custom_cols);
    let (fields_row, show_src_ident, show_dst_ident) = sr_fields_row(
        bulk,
        &src_fields,
        &dest_fields,
        is_readonly_src,
        p,
        ready,
        overlays,
    );

    let func_options: Vec<rune_kit::SelectOption> =
        if bulk.sr_replace_func == Some(TitleCase::SwapCase) {
            title_case_select_options("none", "None").into()
        } else {
            sr_case_select_options("none", "None").into()
        };
    let func_current = title_case_option_id("none", bulk.sr_replace_func);
    let func_ctrl = row().child(theme::field_select(
        theme::FieldSelectSpec {
            key: "bulk-sr-func".into(),
            label: "Case transform".into(),
            current: Some(func_current),
            width: Some(160.),
            disabled: !ready,
            p,
        },
        func_options,
        bulk.sr_replace_func_select,
        |s: &mut State| &mut s.tools.bulk.sr_replace_func_select,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.sr_replace_func = parse_title_case_option(picked);
            s.tools.bulk.clear_sr_preview();
        },
        overlays,
    ));

    let mut tab_body = col()
        .key("bulk-tab-sr")
        .w_full()
        .gap(12.)
        .child(
            muted(
                "Search and replace text (literal, regex, or template) in one step or a chained sequence.",
                p,
            )
            .key("bulk-sr-intro"),
        )
        .child(sr_presets_panel(bulk, p, ready, overlays))
        .child(fields_row);

    if is_template_src {
        tab_body = tab_body.child(
            Field::new()
                .label("Template")
                .control(
                    theme::text_input_control(
                        &bulk.sr_template,
                        "Template",
                        "{authors} - {title}",
                        p,
                        ready,
                        |s| &mut s.tools.bulk.sr_template,
                    )
                    .on_change(|s: &mut State, _| s.tools.bulk.clear_sr_preview())
                    .build(kit)
                    .key("bulk-sr-template"),
                )
                .build(kit)
                .key("bulk-sr-template-row")
                .w_full(),
        );
    }

    if show_src_ident || show_dst_ident {
        let mut ident_row = row().key("bulk-sr-ident-row").w_full().gap(12.).flex_wrap();
        if show_src_ident {
            ident_row = ident_row.child(
                Field::new()
                    .label("Source identifier type")
                    .control(
                        theme::text_input_control(
                            &bulk.sr_src_ident,
                            "Source identifier type",
                            "All identifiers (blank), or e.g. isbn, doi",
                            p,
                            ready,
                            |s| &mut s.tools.bulk.sr_src_ident,
                        )
                        .on_change(|s: &mut State, _| s.tools.bulk.clear_sr_preview())
                        .build(kit)
                        .key("bulk-sr-src-ident"),
                    )
                    .build(kit)
                    .key("bulk-sr-src-ident-field")
                    .grow(1.)
                    .min_w(160.),
            );
        }
        if show_dst_ident {
            ident_row = ident_row.child(
                Field::new()
                    .label("Destination identifier type")
                    .control(
                        theme::text_input_control(
                            &bulk.sr_dst_ident,
                            "Destination identifier type",
                            if bulk.sr_field == "identifiers" {
                                "e.g. isbn, doi, url"
                            } else {
                                "e.g. isbn, doi, or * for key:value"
                            },
                            p,
                            ready,
                            |s| &mut s.tools.bulk.sr_dst_ident,
                        )
                        .on_change(|s: &mut State, _| s.tools.bulk.clear_sr_preview())
                        .build(kit)
                        .key("bulk-sr-dst-ident"),
                    )
                    .build(kit)
                    .key("bulk-sr-dst-ident-field")
                    .grow(1.)
                    .min_w(160.),
            );
        }
        tab_body = tab_body.child(ident_row);
    }

    let has_any_step = bulk.has_active_sr_input() || !bulk.sr_steps.is_empty();
    tab_body = tab_body.child(
        row()
            .key("bulk-sr-pattern-row")
            .w_full()
            .gap(12.)
            .flex_wrap()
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
                        .on_change(|s: &mut State, _| s.tools.bulk.clear_sr_preview())
                        .build(kit)
                        .key("bulk-sr-search"),
                    )
                    .build(kit)
                    .grow(1.)
                    .min_w(160.),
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
                        .on_change(|s: &mut State, _| s.tools.bulk.clear_sr_preview())
                        .build(kit)
                        .key("bulk-sr-replace"),
                    )
                    .build(kit)
                    .grow(1.)
                    .min_w(160.),
            )
            .child(
                Field::new()
                    .label("Case transform")
                    .control(func_ctrl)
                    .build(kit),
            ),
    );
    let editing_step = bulk
        .sr_editing_step
        .filter(|&idx| idx < bulk.sr_steps.len());
    let mut options_row = row()
        .key("bulk-sr-options-row")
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
                s.tools.bulk.clear_sr_preview();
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
                s.tools.bulk.clear_sr_preview();
            },
        ));
    if bulk.sr_regex {
        options_row = options_row.child(theme::switch_control(
            "bulk-sr-split",
            "Split result",
            bulk.sr_split_result,
            p,
            ready,
            |s| {
                s.tools.bulk.sr_split_result = !s.tools.bulk.sr_split_result;
                s.tools.bulk.clear_sr_preview();
            },
        ));
    }
    options_row = options_row.child(button(
        "bulk-sr-add-step",
        if editing_step.is_some() {
            "Update step"
        } else {
            "Add to sequence"
        },
        p,
        ready && bulk.has_active_sr_input(),
        |s, _| s.add_sr_step(),
    ));
    if editing_step.is_some() {
        options_row = options_row.child(button(
            "bulk-sr-cancel-edit",
            "Cancel edit",
            p,
            ready,
            |s, _| s.tools.bulk.cancel_sr_step_edit(),
        ));
    }
    options_row = options_row.child(tonal_button(
        "bulk-sr-preview",
        "Preview matches",
        p,
        ready && has_any_step && has_targets,
        |s, _| s.preview_bulk_sr(),
    ));
    tab_body = tab_body.child(options_row);
    if let Some(seq) = sr_sequence_panel(bulk, custom_cols, editing_step, p, ready) {
        tab_body = tab_body.child(seq);
    }
    if let Some(prev) = sr_preview_panel(s, bulk, custom_cols, p) {
        tab_body = tab_body.child(prev);
    }
    tab_body
}

fn transform_tab_view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let bulk = &s.tools.bulk;
    let target = bulk.tr_target;

    let target_labels: Vec<String> = TransformTarget::ALL
        .iter()
        .map(|&t| {
            let n = bulk.tr_rules_for(t).len();
            if n > 0 {
                format!("{} ({n})", t.label())
            } else {
                t.label().to_owned()
            }
        })
        .collect();
    let target_refs: Vec<&str> = target_labels.iter().map(String::as_str).collect();
    let target_ctrl = row().child(segmented_control(
        "bulk-tr-target",
        "Category to transform",
        &target_refs,
        target.index(),
        p,
        ready,
        |s, idx, _| {
            let next = TransformTarget::from_index(idx);
            if s.tools.bulk.tr_target != next {
                s.tools.bulk.tr_target = next;
                s.tools.bulk.tr_query = TextEdit::new("");
                s.tools.bulk.tr_replace = TextEdit::new("");
            }
        },
    ));

    let action_options = [
        rune_kit::SelectOption::new("replace", "Replace"),
        rune_kit::SelectOption::new("remove", "Remove"),
        rune_kit::SelectOption::new("keep", "Keep"),
        rune_kit::SelectOption::new("split", "Split"),
        rune_kit::SelectOption::new("lower", "Lower case"),
        rune_kit::SelectOption::new("upper", "Upper case"),
        rune_kit::SelectOption::new("capitalize", "Capitalize"),
        rune_kit::SelectOption::new("title", "Title case"),
    ];
    let action_current = match bulk.tr_action {
        TransformAction::Replace => "replace",
        TransformAction::Remove => "remove",
        TransformAction::Keep => "keep",
        TransformAction::Split => "split",
        TransformAction::Lower => "lower",
        TransformAction::Upper => "upper",
        TransformAction::Capitalize => "capitalize",
        TransformAction::TitleCase => "title",
    };
    let action_select = theme::field_select(
        theme::FieldSelectSpec {
            key: "bulk-tr-action".into(),
            label: "Action".into(),
            current: Some(action_current),
            width: Some(160.),
            disabled: !ready,
            p,
        },
        action_options,
        bulk.tr_action_select,
        |s: &mut State| &mut s.tools.bulk.tr_action_select,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.tr_action = match picked {
                "remove" => TransformAction::Remove,
                "keep" => TransformAction::Keep,
                "split" => TransformAction::Split,
                "lower" => TransformAction::Lower,
                "upper" => TransformAction::Upper,
                "capitalize" => TransformAction::Capitalize,
                "title" => TransformAction::TitleCase,
                _ => TransformAction::Replace,
            };
        },
        overlays,
    );

    let match_options = [
        rune_kit::SelectOption::new("one_of", "Is one of"),
        rune_kit::SelectOption::new("not_one_of", "Is not one of"),
        rune_kit::SelectOption::new("matches", "Matches pattern"),
        rune_kit::SelectOption::new("not_matches", "Does not match pattern"),
        rune_kit::SelectOption::new("has", "Contains"),
        rune_kit::SelectOption::new("not_has", "Does not contain"),
    ];
    let match_current = match bulk.tr_match {
        TransformMatch::OneOf => "one_of",
        TransformMatch::NotOneOf => "not_one_of",
        TransformMatch::Matches => "matches",
        TransformMatch::NotMatches => "not_matches",
        TransformMatch::Has => "has",
        TransformMatch::NotHas => "not_has",
    };
    let match_select = theme::field_select(
        theme::FieldSelectSpec {
            key: "bulk-tr-match".into(),
            label: "Condition".into(),
            current: Some(match_current),
            width: Some(200.),
            disabled: !ready,
            p,
        },
        match_options,
        bulk.tr_match_select,
        |s: &mut State| &mut s.tools.bulk.tr_match_select,
        |s: &mut State, picked: &str, _| {
            s.tools.bulk.tr_match = match picked {
                "not_one_of" => TransformMatch::NotOneOf,
                "matches" => TransformMatch::Matches,
                "not_matches" => TransformMatch::NotMatches,
                "has" => TransformMatch::Has,
                "not_has" => TransformMatch::NotHas,
                _ => TransformMatch::OneOf,
            };
        },
        overlays,
    );

    let query_placeholder = match bulk.tr_match {
        TransformMatch::OneOf | TransformMatch::NotOneOf => {
            if target == TransformTarget::Authors {
                "e.g. Author One & Author Two"
            } else {
                "e.g. Sci-Fi, Fantasy"
            }
        }
        TransformMatch::Matches | TransformMatch::NotMatches => "Regular expression pattern",
        TransformMatch::Has | TransformMatch::NotHas => "Substring to match",
    };
    let needs_replace = matches!(
        bulk.tr_action,
        TransformAction::Replace | TransformAction::Split
    );
    let mut inputs_row = row()
        .key("bulk-tr-inputs-row")
        .w_full()
        .gap(12.)
        .flex_wrap()
        .child(
            Field::new()
                .label("Match value or pattern")
                .control(text_field(
                    &bulk.tr_query,
                    "bulk-tr-query",
                    "Match value or pattern",
                    query_placeholder,
                    p,
                    ready,
                    |s| &mut s.tools.bulk.tr_query,
                ))
                .build(kit)
                .key("bulk-tr-query-field")
                .grow(1.)
                .min_w(180.),
        );
    if needs_replace {
        let (rep_label, rep_placeholder) = if bulk.tr_action == TransformAction::Split {
            ("Split separator", "e.g. / or ;")
        } else {
            ("Replacement", "Replacement value")
        };
        inputs_row = inputs_row.child(
            Field::new()
                .label(rep_label)
                .control(text_field(
                    &bulk.tr_replace,
                    "bulk-tr-replace",
                    rep_label,
                    rep_placeholder,
                    p,
                    ready,
                    |s| &mut s.tools.bulk.tr_replace,
                ))
                .build(kit)
                .key("bulk-tr-replace-field")
                .grow(1.)
                .min_w(160.),
        );
    }

    let mut body = col()
        .key("bulk-tab-transform")
        .w_full()
        .gap(12.)
        .child(muted(
            "Build ordered rules to rename, split, remove, or re-case tags, authors, publishers, and series.",
            p,
        ))
        .child(
            Field::new()
                .label("Target field")
                .control(target_ctrl)
                .build(kit),
        )
        .child(
            row()
                .key("bulk-tr-selects-row")
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(Field::new().label("Action").control(action_select).build(kit))
                .child(Field::new().label("Condition").control(match_select).build(kit)),
        )
        .child(inputs_row)
        .child(row().gap(8.).child(tonal_button(
            "bulk-tr-add",
            "Add rule",
            p,
            ready && tr_query_has_input(bulk.tr_match, &bulk.tr_query.text),
            |s, _| s.add_tr_rule(),
        )));

    let active_rules = bulk.tr_rules_for(target);
    if !active_rules.is_empty() {
        let count = active_rules.len();
        let mut list = theme::inset_panel(p)
            .key("bulk-tr-rules-list")
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        section(&format!("{} rules ({count})", target.label()), p)
                            .grow(1.)
                            .min_w(0.),
                    )
                    .child(button(
                        "bulk-tr-clear",
                        "Clear rules",
                        p,
                        ready,
                        move |s, _| s.tools.bulk.clear_tr_rules(target),
                    )),
            );
        for (idx, rule) in active_rules.iter().enumerate() {
            let desc = format!("{}. {}", idx + 1, describe_tr_rule(rule));
            list = list.child(
                row()
                    .key(format!("bulk-tr-rule-row-{idx}"))
                    .w_full()
                    .center_y()
                    .flex_wrap()
                    .gap(8.)
                    .child(
                        muted(desc, p)
                            .key(format!("bulk-tr-rule-desc-{idx}"))
                            .grow(1.)
                            .min_w(0.)
                            .wrap_anywhere(),
                    )
                    .child(
                        row()
                            .gap(4.)
                            .child(button(
                                &format!("bulk-tr-rule-up-{idx}"),
                                "↑",
                                p,
                                ready && idx > 0,
                                move |s, _| s.tools.bulk.move_tr_rule(target, idx, -1),
                            ))
                            .child(button(
                                &format!("bulk-tr-rule-down-{idx}"),
                                "↓",
                                p,
                                ready && idx + 1 < count,
                                move |s, _| s.tools.bulk.move_tr_rule(target, idx, 1),
                            ))
                            .child(button(
                                &format!("bulk-tr-rule-del-{idx}"),
                                "Remove",
                                p,
                                ready,
                                move |s, _| s.tools.bulk.remove_tr_rule(target, idx),
                            )),
                    ),
            );
        }
        body = body.child(list);
    }
    body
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
    let tr_count =
        bulk.tr_tags.len() + bulk.tr_authors.len() + bulk.tr_publisher.len() + bulk.tr_series.len();
    let tr_tab_label = if tr_count > 0 {
        format!("Transform ({tr_count})")
    } else {
        "Transform".to_owned()
    };
    let tab_idx = match bulk.tab {
        BulkTab::Basic => 0,
        BulkTab::Custom => 1,
        BulkTab::SearchReplace => 2,
        BulkTab::Transform => 3,
    };
    let tabs = row().w_full().min_w(0.).child(segmented_tabs(
        "bulk-tabs",
        "Bulk metadata sections",
        &[
            "Basic",
            custom_tab_label.as_str(),
            "Find & replace",
            tr_tab_label.as_str(),
        ],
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
                2 => {
                    if s.tools.bulk.tab != BulkTab::SearchReplace {
                        s.tools.bulk.clear_sr_preview();
                    }
                    if !s.tools.bulk.sr_saved_loaded {
                        s.tools.bulk.reload_sr_presets();
                    }
                    s.tools.bulk.tab = BulkTab::SearchReplace;
                }
                _ => s.tools.bulk.tab = BulkTab::Transform,
            }
        },
    ));

    let tab_body = match bulk.tab {
        BulkTab::Basic => basic_tab_view(s, p, overlays),
        BulkTab::Custom => custom_tab_view(s, p, overlays),
        BulkTab::SearchReplace => search_replace_tab_view(s, !target_ids.is_empty(), p, overlays),
        BulkTab::Transform => transform_tab_view(s, p, overlays),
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
