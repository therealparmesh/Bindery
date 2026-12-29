//! Tag Browser sidebar section and hierarchical/partitioned category rows.
use super::format_custom_display_value;
use crate::{
    State,
    theme::{self, Palette, muted, section, segmented_control},
};
use rune::{El, col, row, text, tok::TextStyle};
use rune_kit::{ControlSize, Divider};

struct TbRow {
    val: String,
    display: String,
    detail: String,
    depth: u8,
    has_children: bool,
    can_manage: bool,
    can_edit_link: bool,
    can_edit_note: bool,
}

struct TbRowCtx<'a> {
    field: &'a str,
    title: &'a str,
    depth_offset: u8,
    filtering: bool,
    p: Palette,
}

fn build_tb_item_row(s: &State, ctx: &TbRowCtx<'_>, idx: usize, item: &TbRow) -> El {
    let TbRowCtx {
        field,
        title: field_title,
        depth_offset,
        filtering,
        p,
    } = *ctx;
    let kit = theme::kit_ref(p);
    let state = s
        .tag_filters
        .get(&(field.to_owned(), item.val.clone()))
        .copied();
    let prefix = match state {
        Some(true) => "+ ",
        Some(false) => "− ",
        None => "",
    };
    let f_owned = field.to_owned();
    let v_owned = item.val.clone();
    let f_ctx = field.to_owned();
    let t_ctx = field_title.to_owned();
    let v_ctx = item.val.clone();
    let can_manage = item.can_manage;
    let can_edit_link = item.can_edit_link;
    let can_edit_note = item.can_edit_note;
    let mut sb_row = rune_kit::SidebarRow::new(format!("{prefix}{}", item.display))
        .detail(item.detail.clone())
        .depth(item.depth.saturating_add(depth_offset).min(6))
        .selected(state.is_some())
        .select_only()
        .on_select(move |s: &mut State, _| {
            if !s.busy {
                s.toggle_tag_filter(&f_owned, &v_owned);
            }
        });
    if item.has_children && !filtering {
        let node_key = (field.to_owned(), item.val.clone());
        let is_collapsed = s.tag_browser_collapsed_nodes.contains(&node_key);
        let toggle_label = if is_collapsed {
            format!("Expand {}", item.display)
        } else {
            format!("Collapse {}", item.display)
        };
        let glyph = if is_collapsed { "▸" } else { "▾" };
        sb_row = sb_row.trailing(
            row()
                .key(format!("tb-toggle-{field}-{idx}"))
                .size(20., 20.)
                .center()
                .radius(4.)
                .label(toggle_label)
                .focusable(false)
                .preserve_focus_on_press(true)
                .on_press(move |s: &mut State| {
                    if !s.busy && !s.tag_browser_collapsed_nodes.remove(&node_key) {
                        s.tag_browser_collapsed_nodes.insert(node_key.clone());
                    }
                })
                .child(
                    text(glyph)
                        .font(TextStyle::new(11., 500.))
                        .color(p.on_surface_variant),
                ),
        );
    }
    sb_row
        .build(kit)
        .key(format!("tb-item-{field}-{idx}"))
        .on_secondary_press(move |s: &mut State, press, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            let mut menu = rune::PopupMenu::new()
                .item(rune::PopupItem::new("include", "Show only this"))
                .item(rune::PopupItem::new("exclude", "Hide this"))
                .item(rune::PopupItem::new("clear", "Clear filter"));
            if can_manage || can_edit_link || can_edit_note {
                menu = menu.separator();
                if can_edit_link {
                    menu = menu.item(rune::PopupItem::new("manage-link", "Manage link…"));
                }
                if can_edit_note {
                    menu = menu.item(rune::PopupItem::new("edit-note", "View/edit note…"));
                }
                if can_manage {
                    menu = menu.item(rune::PopupItem::new("manage", "Rename or delete…"));
                }
            }
            let f_pick = f_ctx.clone();
            let t_pick = t_ctx.clone();
            let v_pick = v_ctx.clone();
            tx.popup_menu(menu, press, move |s: &mut State, picked, _| {
                if s.busy {
                    return;
                }
                let Some(id) = picked else { return };
                match id {
                    "include" => {
                        s.tag_filters.insert((f_pick, v_pick), true);
                        s.filter();
                    }
                    "exclude" => {
                        s.tag_filters.insert((f_pick, v_pick), false);
                        s.filter();
                    }
                    "clear" => {
                        s.tag_filters.remove(&(f_pick, v_pick));
                        s.filter();
                    }
                    "manage-link" => s.open_category_link_dialog(&f_pick, &t_pick, &v_pick),
                    "edit-note" => s.open_category_note_dialog(&f_pick, &t_pick, &v_pick),
                    "manage" => {
                        s.open_tools();
                        s.tools.open_manage_category(&f_pick, &v_pick);
                    }
                    _ => {}
                }
            });
        })
}

pub(crate) fn category_supports_notes(
    field: &str,
    custom_col: Option<&bindery_catalogue::library::CustomColumnSummary>,
) -> bool {
    matches!(
        field,
        "tags" | "authors" | "series" | "publisher" | "languages"
    ) || custom_col
        .is_some_and(|c| c.editable && matches!(c.kind.as_str(), "text" | "series" | "enumeration"))
}

fn tag_browser_section(
    s: &State,
    lib: &crate::Library,
    extra_cats: &crate::catalogue::ExtraCategories,
    field: &str,
    title: &str,
    items: &[(String, usize)],
    p: Palette,
) -> Option<rune_kit::SidebarSection> {
    let needle = s.tag_browser_filter.text.trim().to_lowercase();
    let custom_col = field
        .starts_with('#')
        .then(|| lib.custom_columns.iter().find(|c| c.key == field))
        .flatten();
    let hierarchical = lib.is_hierarchical(field)
        && !matches!(field, "rating" | "formats" | "identifiers")
        && custom_col.is_none_or(|c| !matches!(c.kind.as_str(), "bool" | "rating" | "datetime"));

    let manageable = matches!(field, "tags" | "authors" | "series" | "publisher");
    let custom_normalized = custom_col.is_some_and(|c| {
        c.editable && matches!(c.kind.as_str(), "text" | "series" | "enumeration")
    });
    let linkable = manageable || custom_normalized;
    let notable = category_supports_notes(field, custom_col);

    let (rows, section_count): (Vec<TbRow>, usize) = if hierarchical {
        let sep = lib.hierarchy_separator(field);
        let (hrows, item_count) = crate::catalogue::build_hierarchy_rows(
            field,
            items,
            sep,
            &extra_cats.hierarchical_counts,
            &needle,
            s.tag_browser_sort_count,
            &s.tag_browser_collapsed_nodes,
        );
        let mapped = hrows
            .into_iter()
            .map(|r| {
                let detail =
                    if r.has_children && r.direct_count > 0 && r.direct_count < r.total_count {
                        format!("{}/{}", r.direct_count, r.total_count)
                    } else {
                        format!("{}", r.total_count)
                    };
                let concrete = r.direct_count > 0;
                TbRow {
                    val: r.full_path,
                    display: r.label,
                    detail,
                    depth: r.depth.min(6),
                    has_children: r.has_children,
                    can_manage: manageable && concrete,
                    can_edit_link: linkable && concrete,
                    can_edit_note: notable && concrete,
                }
            })
            .collect();
        (mapped, item_count)
    } else {
        let mut filtered: Vec<(String, String, usize)> = items
            .iter()
            .filter_map(|(val, count)| {
                let display = if field == "rating" {
                    val.parse::<usize>()
                        .map(|n| "★".repeat(n))
                        .unwrap_or_else(|_| val.clone())
                } else if let Some(col_info) = custom_col {
                    format_custom_display_value(col_info, std::slice::from_ref(val), None)
                } else {
                    val.clone()
                };
                let matched = needle.is_empty()
                    || val.to_lowercase().contains(&needle)
                    || display.to_lowercase().contains(&needle);
                matched.then(|| (val.clone(), display, *count))
            })
            .collect();
        if s.tag_browser_sort_count {
            // Stable sort preserves Library::categories() tie-break order (e.g. author_sort).
            filtered.sort_by_key(|a| std::cmp::Reverse(a.2));
        }
        let count = filtered.len();
        let mapped = filtered
            .into_iter()
            .map(|(val, display, count)| TbRow {
                val,
                display,
                detail: format!("{count}"),
                depth: 0,
                has_children: false,
                can_manage: manageable,
                can_edit_link: linkable,
                can_edit_note: notable,
            })
            .collect();
        (mapped, count)
    };
    if rows.is_empty() {
        return None;
    }
    let expanded = !needle.is_empty() || s.tag_browser_expanded.contains(field);
    let field_toggle = field.to_owned();
    let kit = theme::kit_ref(p);
    let mut section_ctrl = rune_kit::SidebarSection::new(title)
        .key(format!("tb-sec-{field}"))
        .collapsed(!expanded)
        .count(section_count)
        .on_toggle(move |s: &mut State, _| {
            if !s.tag_browser_expanded.remove(&field_toggle) {
                s.tag_browser_expanded.insert(field_toggle.clone());
            }
        });

    if expanded {
        let filtering = !needle.is_empty();
        // Group top-level items (or all flat items) into collapsible Calibre partitions when above threshold.
        let top_starts: Vec<usize> = if hierarchical {
            rows.iter()
                .enumerate()
                .filter_map(|(i, r)| (r.depth == 0).then_some(i))
                .collect()
        } else {
            (0..rows.len()).collect()
        };
        let cats = s.scoped_categories();
        let top_labels: Vec<&str> = top_starts
            .iter()
            .map(|&i| {
                crate::catalogue::partition_key(
                    cats,
                    field,
                    &rows[i].val,
                    &rows[i].display,
                    s.tag_browser_sort_count,
                )
            })
            .collect();
        let partitions = (!filtering)
            .then(|| {
                crate::catalogue::partition_ranges(
                    field,
                    &top_labels,
                    s.tag_browser_sort_count,
                    &s.tag_browser_partition,
                )
            })
            .flatten();

        if let Some(buckets) = partitions {
            let item_ctx = TbRowCtx {
                field,
                title,
                depth_offset: 1,
                filtering,
                p,
            };
            for (b_idx, bucket) in buckets.into_iter().enumerate() {
                let part_key = (field.to_owned(), bucket.id.clone());
                let is_open = s.tag_browser_expanded_partitions.contains(&part_key);
                let row_start = top_starts[bucket.range.start];
                let row_end = top_starts
                    .get(bucket.range.end)
                    .copied()
                    .unwrap_or(rows.len());
                let item_count = bucket.range.len();
                let chevron = if is_open { "▾" } else { "▸" };
                section_ctrl = section_ctrl.row(
                    rune_kit::SidebarRow::new(bucket.label)
                        .detail(format!("{item_count}"))
                        .select_only()
                        .trailing(
                            text(chevron)
                                .font(TextStyle::new(11., 500.))
                                .color(p.on_surface_variant),
                        )
                        .on_select(move |s: &mut State, _| {
                            if !s.busy && !s.tag_browser_expanded_partitions.remove(&part_key) {
                                s.tag_browser_expanded_partitions.insert(part_key.clone());
                            }
                        })
                        .build(kit)
                        .key(format!("tb-part-{field}-{b_idx}")),
                );
                if is_open {
                    for (idx, item) in rows.iter().enumerate().take(row_end).skip(row_start) {
                        section_ctrl = section_ctrl.row(build_tb_item_row(s, &item_ctx, idx, item));
                    }
                }
            }
        } else {
            let item_ctx = TbRowCtx {
                field,
                title,
                depth_offset: 0,
                filtering,
                p,
            };
            for (idx, item) in rows.iter().enumerate() {
                section_ctrl = section_ctrl.row(build_tb_item_row(s, &item_ctx, idx, item));
            }
        }
    }
    Some(section_ctrl)
}

pub(super) fn tag_browser(s: &State, lib: &crate::Library, p: Palette) -> El {
    let cats = s.scoped_categories();
    let extra_cats = s.scoped_extra_categories();
    let kit = theme::kit_ref(p);

    let mut header = row()
        .key("tb-header")
        .w_full()
        .center_y()
        .gap(8.)
        .child(section("Tag browser", p).grow(1.).min_w(0.).truncate());
    if !s.tag_filters.is_empty() {
        header = header.child(
            rune_kit::Button::new(format!("Clear ({})", s.tag_filters.len()))
                .variant(rune_kit::ButtonVariant::Neutral)
                .control_size(rune_kit::ControlSize::Small)
                .disabled(s.busy)
                .on_press(|s: &mut State| {
                    s.tag_filters.clear();
                    s.filter();
                })
                .build(kit)
                .key("tb-clear-filters"),
        );
    }

    let controls = row()
        .key("tb-controls")
        .w_full()
        .gap(8.)
        .flex_wrap()
        .child(segmented_control(
            "tb-sort",
            "Sort categories",
            &["A–Z", "Count"],
            usize::from(s.tag_browser_sort_count),
            p,
            !s.busy,
            |s, idx, _| s.tag_browser_sort_count = idx == 1,
        ))
        .child(segmented_control(
            "tb-match",
            "Category match mode",
            &["All", "Any"],
            usize::from(s.tag_browser_match_any),
            p,
            !s.busy,
            |s, idx, _| {
                s.tag_browser_match_any = idx == 1;
                s.filter();
            },
        ));

    let filter_box = theme::search_input_control(
        &s.tag_browser_filter,
        "Filter categories",
        "Filter categories…",
        p,
        !s.busy,
        |s: &mut State| &mut s.tag_browser_filter,
        |s: &mut State, _| s.tag_browser_filter.replace_text(""),
    )
    .build(kit)
    .key("tb-filter");

    let mut sidebar = rune_kit::Sidebar::new()
        .label("Tag browser")
        .inset(4.)
        .header_gap(8.)
        .header_padding(0., 8.)
        .row_gap(4.)
        .header(header)
        .header(filter_box)
        .header(controls)
        .header(Divider::horizontal().build(kit).opacity(0.5).key("tb-div"));

    let sections = [
        ("authors", "Authors", cats.authors.as_slice()),
        ("series", "Series", cats.series.as_slice()),
        ("tags", "Tags", cats.tags.as_slice()),
        ("publisher", "Publishers", cats.publishers.as_slice()),
        ("formats", "Formats", cats.formats.as_slice()),
        ("languages", "Languages", cats.languages.as_slice()),
        ("rating", "Rating", cats.ratings.as_slice()),
        (
            "identifiers",
            "Identifiers",
            extra_cats.identifiers.as_slice(),
        ),
        (
            "user_categories",
            "User categories",
            extra_cats.user_categories.as_slice(),
        ),
    ];
    let mut any = false;
    for (field, title, items) in sections {
        if let Some(sec) = tag_browser_section(s, lib, extra_cats, field, title, items, p) {
            sidebar = sidebar.section(sec);
            any = true;
        }
    }
    for col_info in &lib.custom_columns {
        if !lib.is_category_column(&col_info.key) {
            continue;
        }
        if let Some(items) = cats.custom.get(&col_info.key)
            && let Some(sec) =
                tag_browser_section(s, lib, extra_cats, &col_info.key, &col_info.name, items, p)
        {
            sidebar = sidebar.section(sec);
            any = true;
        }
    }
    if !any {
        let filtering = !s.tag_browser_filter.text.trim().is_empty();
        let mut empty = col()
            .key("tb-empty")
            .w_full()
            .padding(12.)
            .gap(8.)
            .center()
            .child(
                muted(
                    if filtering {
                        "No matching categories."
                    } else {
                        "No categories in this library yet."
                    },
                    p,
                )
                .align(rune::Align::Center),
            );
        if filtering {
            empty = empty.child(
                rune_kit::Button::new("Clear filter")
                    .variant(rune_kit::ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(s.busy)
                    .on_press(|s: &mut State| {
                        s.tag_browser_filter.replace_text("");
                    })
                    .build(kit)
                    .key("tb-clear-search"),
            );
        }
        sidebar = sidebar.child(empty);
    }

    col()
        .w_full()
        .h_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .pr(8.)
        .child(
            col()
                .key("tag-browser")
                .w_full()
                .h_full()
                .grow(1.)
                .min_w(0.)
                .min_h(0.)
                .padding(8.)
                .radius(14.)
                .fill(p.surface_container_low)
                .border(1., p.outline_variant)
                .child(sidebar.build(kit).grow(1.)),
        )
}
