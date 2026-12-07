use crate::{
    PAGE_SIZE, State, dialog,
    theme::{self, Palette},
};
use rune::{Cx, El, ScrollSpec, col, el, row, text, tok::TextStyle};

pub(crate) use crate::theme::{
    BadgeTone, badge, button, card, danger_button, display, divider, elevated_card, field_label,
    filled_button, heading, headline, multiline_field, muted, section, segmented_control,
    segmented_tabs, status_banner, subtle_divider, surface_card, text_field, text_input_control,
    title_sm, tonal_button, top_bar, v_divider,
};

fn mount_overlays(
    s: &State,
    cx: &Cx<State>,
    p: Palette,
    allow_cover_preview: bool,
    base: El,
    mut overlays: Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    if s.shortcuts_open {
        mount_shortcuts_dialog(p, kit, &mut overlays);
    }
    if allow_cover_preview
        && s.cover_lightbox
        && let (Some(cover), Some(book)) = (&s.cover, s.book())
    {
        mount_cover_preview(s, cover, book, cx, p, kit, &mut overlays);
    }
    if let Some(req) = &s.popup_menu {
        let _ = rune_kit::Menu::from_popup_menu(
            "in-window-popup-menu",
            req,
            |s: &mut State, picked, tx| {
                s.popup_menu = None;
                tx.resolve_popup_menu(picked);
            },
        )
        .build(kit, &mut overlays);
    }
    rune_kit::root(base, overlays)
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.theme_override.unwrap_or_else(|| cx.system_dark());
    let p = theme::palette(dark);
    let mut overlays = Vec::new();
    if let Some(pane) = &s.full_text {
        return mount_overlays(
            s,
            cx,
            p,
            false,
            crate::full_text::view(s, pane, p),
            overlays,
        );
    }
    if let Some(pane) = &s.annotations {
        return mount_overlays(
            s,
            cx,
            p,
            false,
            crate::annotations::view(s, pane, p),
            overlays,
        );
    }
    if let Some(edit) = &s.export_editor {
        return mount_overlays(
            s,
            cx,
            p,
            false,
            crate::export_settings::view(edit, s.busy, p),
            overlays,
        );
    }
    if let Some(batch) = &s.duplicate_review {
        return mount_overlays(
            s,
            cx,
            p,
            false,
            crate::duplicates::view(s, batch, p),
            overlays,
        );
    }
    if !s.tools_visible
        && !s.devices.visible
        && let Some(editor) = &s.editor
    {
        let base = crate::metadata::view(s, editor, p, &mut overlays);
        return mount_overlays(s, cx, p, false, base, overlays);
    }
    let ready = !s.busy;
    let in_library = !s.tools_visible && !s.devices.visible;

    let brand = row()
        .center_y()
        .gap(8.)
        .child(
            row()
                .w(28.)
                .h(28.)
                .radius(8.)
                .fill(p.primary)
                .center()
                .child(
                    text("B")
                        .font(TextStyle::new(15., 700.))
                        .color(p.on_primary),
                ),
        )
        .child(heading("Bindery", 18., p));

    let nav_idx = if s.devices.visible {
        1
    } else if s.tools_visible {
        2
    } else {
        0
    };
    let nav_group = segmented_tabs(
        "primary-nav",
        "Primary navigation",
        &["Library", "Devices", "Library tools"],
        nav_idx,
        p,
        ready,
        |s, idx, _| match idx {
            0 => {
                s.tools_visible = false;
                s.close_devices();
                s.protected = Default::default();
            }
            1 => {
                s.tools_visible = false;
                s.protected = Default::default();
                s.show_devices();
            }
            _ => {
                s.protected = Default::default();
                s.open_tools();
            }
        },
    );

    let mut bar = row()
        .w_full()
        .center_y()
        .gap(12.)
        .child(brand)
        .child(v_divider(p))
        .child(nav_group);

    if let Some(lib) = &s.library {
        let name = lib.root.file_name().unwrap_or_default().to_string_lossy();
        let total = lib.books.len();
        let count_label = if total == 1 {
            "1 book".to_string()
        } else {
            format!("{total} books")
        };
        bar = bar.child(v_divider(p)).child(
            row()
                .center_y()
                .gap(8.)
                .grow(1.)
                .min_w(0.)
                .child(
                    text(name.into_owned())
                        .font(TextStyle::new(14., 620.))
                        .color(p.on_surface)
                        .truncate(),
                )
                .child(badge(count_label, BadgeTone::Neutral, p))
                .child(button("open", "Switch", p, ready, |s, tx| {
                    let recent = bindery_catalogue::preferences::recent_libraries();
                    if recent.is_empty() {
                        State::open(tx, false);
                        return;
                    }
                    let current = s.root();
                    let mut menu = rune::PopupMenu::new();
                    for (idx, path) in recent.iter().take(12).enumerate() {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let is_cur = current.as_ref().is_some_and(|c| c == path);
                        menu = menu.item(
                            rune::PopupItem::new(format!("recent:{idx}"), name).checked(is_cur),
                        );
                    }
                    menu = menu
                        .separator()
                        .item(rune::PopupItem::new("browse", "Browse for library…"))
                        .item(rune::PopupItem::new("create", "Create new library…"));
                    tx.popup_menu(menu, "open", move |s: &mut State, picked, tx| {
                        let Some(id) = picked else { return };
                        if id == "browse" {
                            State::open(tx, false);
                        } else if id == "create" {
                            State::open(tx, true);
                        } else if let Some(rest) = id.strip_prefix("recent:")
                            && let Ok(i) = rest.parse::<usize>()
                            && let Some(path) = recent.get(i)
                        {
                            s.open_library_path(path.clone(), false);
                        }
                    });
                })),
        );
        if in_library && !s.protected.visible {
            bar = bar
                .child(filled_button("add", "Add books", p, ready, |_, tx| {
                    tx.open_files(
                        dialog("Add books to the library"),
                        |s: &mut State, result, _| {
                            if let Some(files) = s.picked(result) {
                                s.import(files)
                            }
                        },
                    );
                }))
                .child(button("add-empty-book", "+ Empty", p, ready, |s, _| {
                    s.add_empty_book()
                }))
                .child(tonal_button(
                    "purchased",
                    "Import purchased",
                    p,
                    ready,
                    |s, _| s.open_protected(),
                ))
                .child(button("refresh", "Refresh", p, ready, |s, _| s.refresh()));
        }
    } else {
        bar = bar.child(el().grow(1.));
    }
    let theme_label = match s.theme_override {
        None => "Auto",
        Some(false) => "Light",
        Some(true) => "Dark",
    };
    bar = bar
        .child(
            button("toggle-theme", theme_label, p, ready, |s, tx| {
                s.cycle_theme(tx);
            })
            .help("Cycle appearance (Auto / Light / Dark)"),
        )
        .child(
            button("toggle-shortcuts", "?", p, ready, |s, _| {
                s.shortcuts_open = !s.shortcuts_open;
            })
            .help("Keyboard shortcuts & gestures"),
        );

    let workspace = if s.tools_visible {
        col()
            .key("pane-tools")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::tools::view(s, p, &mut overlays))
    } else if s.devices.visible {
        col()
            .key("pane-devices")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::device::view(s, p))
    } else if s.protected.visible && s.library.is_some() {
        col()
            .key("pane-protected")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::protected::view(s, p))
    } else if let Some(lib) = &s.library {
        let kit = theme::kit_ref(p);
        let cat_el = catalogue(s, lib, p, &mut overlays);
        let center_and_right = if s.details_visible {
            rune_kit::SplitPane::horizontal(
                s.details_split,
                cat_el,
                details(s, lib, p, &mut overlays),
            )
            .key("split-details")
            .min_sizes(320.0, 280.0)
            .label("Resize catalogue and book details")
            .tab_stop(true)
            .on_change(|s: &mut State, r| s.details_split = r)
            .on_double_press(|s: &mut State| s.details_split = 0.68)
            .build(kit)
        } else {
            cat_el
        };
        let split_body = if s.tag_browser_open {
            rune_kit::SplitPane::horizontal(s.tag_split, tag_browser(s, lib, p), center_and_right)
                .key("split-tags")
                .min_sizes(190.0, 420.0)
                .label("Resize tag browser")
                .tab_stop(true)
                .on_change(|s: &mut State, r| s.tag_split = r)
                .on_double_press(|s: &mut State| s.tag_split = 0.21)
                .build(kit)
        } else {
            center_and_right
        };
        let mut pane = row()
            .key("pane-library")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .on_drop_hover(|s: &mut State, over, _| s.drop_hover_library = over)
            .on_drop_files(|s: &mut State, files, _| {
                s.drop_hover_library = false;
                if !s.busy && !files.is_empty() {
                    s.import(files.to_vec());
                }
            })
            .child(split_body);
        if s.drop_hover_library {
            pane = pane.border(2., p.primary);
        }
        pane
    } else {
        col()
            .key("pane-welcome")
            .grow(1.)
            .w_full()
            .padding(24.)
            .fill(p.surface)
            .center()
            .child(
                elevated_card(p)
                    .w(500.)
                    .center()
                    .padding(36.)
                    .gap(14.)
                    .child(
                        row()
                            .w(52.)
                            .h(52.)
                            .radius(14.)
                            .fill(p.primary_container)
                            .center()
                            .child(
                                text("B")
                                    .font(TextStyle::new(26., 700.))
                                    .color(p.on_primary_container),
                            ),
                    )
                    .child(display("Welcome to Bindery", p))
                    .child(
                        muted(
                            "Open an existing library folder containing metadata.db, or create a fresh library to start organizing your books.",
                            p,
                        )
                        .w_full()
                        .align(rune::Align::Center),
                    )
                    .child(
                        row()
                            .gap(10.)
                            .pt(8.)
                            .child(filled_button("open", "Open library", p, ready, |_, tx| {
                                State::open(tx, false)
                            }))
                            .child(tonal_button("new", "Create library", p, ready, |_, tx| {
                                State::open(tx, true)
                            })),
                    ),
            )
    };

    let mut root = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(p.surface)
        .on_key_preview(|s: &mut State, k, tx| {
            // Let Rune's modal stack (Dialog, Menu, Preview) own keys while an overlay is open,
            // preserving Preview's two-stage Escape (zoom-to-fit, then close) and Menu cleanup.
            if s.popup_menu.is_some()
                || s.shortcuts_open
                || s.cover_lightbox
                || s.convert_target_combo.is_open()
                || s.bulk_convert_combo.is_open()
                || s.sort_select_open
            {
                return false;
            }
            if s.busy
                || s.tools_visible
                || s.devices.visible
                || s.protected.visible
                || s.annotations.is_some()
                || s.editor.is_some()
                || s.full_text.is_some()
                || s.export_editor.is_some()
                || s.duplicate_review.is_some()
                || s.library.is_none()
            {
                return false;
            }
            if (k.mods.cmd || k.mods.ctrl)
                && matches!(&k.key, rune::Key::Text(ch) if ch.eq_ignore_ascii_case("f"))
            {
                tx.focus("search", true);
                return true;
            }
            if s.has_focused_library_input() {
                return false;
            }
            if (k.mods.cmd || k.mods.ctrl)
                && matches!(&k.key, rune::Key::Text(ch) if ch.eq_ignore_ascii_case("a"))
            {
                s.select_all_matching();
                return true;
            }
            if k.mods.ctrl || k.mods.alt || k.mods.cmd || k.mods.logo {
                return false;
            }
            match &k.key {
                rune::Key::Escape => {
                    if s.confirming_removal
                        || s.confirming_bulk_removal
                        || s.confirming_merge
                        || s.bulk_convert_visible
                        || s.conversion_visible
                        || s.saved_searches_open
                        || s.format_change.is_some()
                        || s.attachments.is_some()
                    {
                        s.confirming_removal = false;
                        s.confirming_bulk_removal = false;
                        s.confirming_merge = false;
                        s.bulk_convert_visible = false;
                        s.conversion_visible = false;
                        s.saved_searches_open = false;
                        s.format_change = None;
                        s.attachments = None;
                        return true;
                    }
                    false
                }
                rune::Key::Text(ch) if ch == "/" => {
                    tx.focus("search", true);
                    true
                }
                rune::Key::Up => {
                    s.step_selection(-1);
                    true
                }
                rune::Key::Down => {
                    s.step_selection(1);
                    true
                }
                rune::Key::Text(ch) if ch.eq_ignore_ascii_case("e") => {
                    if s.selected_books.len() >= 2 {
                        s.open_bulk_editor();
                        return true;
                    }
                    if s.selected.is_some() {
                        s.edit();
                        return true;
                    }
                    false
                }
                rune::Key::Text(ch) if ch.eq_ignore_ascii_case("v") => {
                    if s.selected.is_some() {
                        s.view_book(tx);
                        return true;
                    }
                    false
                }
                rune::Key::Text(ch) if ch.eq_ignore_ascii_case("c") => {
                    if s.book().is_some_and(|b| !b.formats.is_empty()) {
                        let had_attachments = s.attachments.take().is_some();
                        if !s.details_visible || had_attachments {
                            s.details_visible = true;
                            s.conversion_visible = true;
                        } else {
                            s.conversion_visible = !s.conversion_visible;
                        }
                        return true;
                    }
                    false
                }
                rune::Key::Text(ch) if ch.eq_ignore_ascii_case("o") => {
                    if s.selected.is_some() {
                        s.open_book_folder(tx);
                        return true;
                    }
                    false
                }
                rune::Key::Text(ch) if ch.eq_ignore_ascii_case("m") => {
                    if s.selected_books.len() >= 2 {
                        s.confirming_merge = !s.confirming_merge;
                        s.confirming_bulk_removal = false;
                        s.bulk_convert_visible = false;
                        return true;
                    }
                    false
                }
                rune::Key::Delete | rune::Key::Backspace => {
                    if !s.selected_books.is_empty() {
                        s.confirming_bulk_removal = true;
                        s.confirming_merge = false;
                        s.bulk_convert_visible = false;
                        return true;
                    }
                    if s.selected.is_some() {
                        s.attachments = None;
                        s.details_visible = true;
                        s.confirming_removal = true;
                        return true;
                    }
                    false
                }
                _ => false,
            }
        })
        .child(top_bar(bar, p))
        .child(workspace);

    if !s.message.is_empty() {
        root = root.child(
            row()
                .key("window-status")
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.busy, p)),
        );
    }
    mount_overlays(s, cx, p, in_library && !s.protected.visible, root, overlays)
}

fn mount_shortcuts_dialog(p: Palette, kit: &rune_kit::Kit, overlays: &mut Vec<El>) {
    let entries: &[(&[&str], &str)] = &[
        (&["↑", "↓"], "Move book selection"),
        (&["Double-click"], "View book in default reader app"),
        (&["Right-click"], "Open book or category context menu"),
        (&["E"], "Edit metadata (or Bulk edit when 2+ books checked)"),
        (&["V"], "View selected book"),
        (&["C"], "Toggle Convert & add formats"),
        (&["O"], "Reveal book folder on disk"),
        (&["M"], "Merge checked books (2+)"),
        (&["Delete"], "Remove selected or checked books"),
        (&["/"], "Focus library search box (or Cmd/Ctrl+F)"),
        (&["Cmd", "A"], "Select all matching books"),
        (&["Shift", "Click"], "Select range of books"),
        (&["Cmd", "Click"], "Toggle book checkbox"),
        (&["Cmd", "S"], "Save inside Edit metadata"),
        (&["Esc"], "Close open dialog, menu, or prompt"),
    ];
    let mut list = col()
        .key("shortcuts-overlay")
        .w_full()
        .px(18.)
        .pb(16.)
        .gap(7.);
    for (keys, desc) in entries {
        list = list.child(
            row()
                .w_full()
                .center_y()
                .gap(12.)
                .child(row().w(146.).child(theme::keybind(keys, p)))
                .child(muted(*desc, p).grow(1.)),
        );
    }
    list = list.child(row().w_full().pt(8.).child(el().grow(1.)).child(button(
        "close-shortcuts",
        "Close",
        p,
        true,
        |s, _| s.shortcuts_open = false,
    )));
    rune_kit::Dialog::new("shortcuts", "Keyboard shortcuts & gestures")
        .description("Drag books out of Bindery to export files, or drop ebooks and covers directly onto the window.")
        .open(true)
        .width(540.)
        .fit()
        .on_close(|s: &mut State| s.shortcuts_open = false)
        .child(list)
        .build(kit, overlays);
}

fn mount_cover_preview(
    s: &State,
    cover: &rune::Image,
    book: &crate::Book,
    cx: &Cx<State>,
    p: Palette,
    kit: &rune_kit::Kit,
    overlays: &mut Vec<El>,
) {
    let (win_w, win_h) = cx.window_size();
    let window = [win_w, win_h];
    let reduced_motion = cx.is_reduced_motion();
    let authors = if book.authors.is_empty() {
        "Unknown author".to_owned()
    } else {
        book.authors.join(" & ")
    };
    overlays.push(
        rune_kit::scrim("cover-lightbox-scrim", |s: &mut State| {
            s.cover_lightbox = false
        })
        .fill(kit.c.scrim),
    );
    let caption = row()
        .px(12.)
        .py(6.)
        .radius(10.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .child(
            text(format!("{} — {authors}", book.title))
                .font(TextStyle::new(12.5, 560.))
                .color(p.on_surface)
                .truncate(),
        );
    let image_el = el()
        .key("cover-lightbox")
        .role("img")
        .label(format!("Cover of {}", book.title))
        .fill(p.surface_container_highest)
        .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit);
    overlays.push(
        rune_kit::Preview::new(
            |s: &mut State| &mut s.cover_zoom,
            s.cover_natural_size,
            image_el,
        )
        .leading(caption)
        .trailing(button("close-cover-lightbox", "Close", p, true, |s, _| {
            s.cover_lightbox = false
        }))
        .on_close(|s: &mut State, _| s.cover_lightbox = false)
        .build(&s.cover_zoom, kit, window, reduced_motion),
    );
}

fn format_series_label(book: &crate::Book) -> Option<String> {
    let series = book.series.as_deref()?;
    let idx = book
        .extra
        .get("series_index")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite());
    match idx {
        Some(n) if (n.fract()).abs() < 1e-6 => Some(format!("{series} [{}]", n as i64)),
        Some(n) => Some(format!("{series} [{n}]")),
        None => Some(series.to_owned()),
    }
}

fn format_rating_stars(book: &crate::Book) -> Option<String> {
    let val = book
        .extra
        .get("rating")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&v| v > 0.0)?;
    let count = (val.round() as usize).clamp(1, 5);
    Some("★".repeat(count))
}

fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn tag_browser_section(
    s: &State,
    field: &str,
    title: &str,
    items: &[(String, usize)],
    p: Palette,
) -> Option<El> {
    let needle = s.tag_browser_filter.text.trim().to_lowercase();
    let mut filtered: Vec<(String, usize)> = items
        .iter()
        .filter(|(val, _)| needle.is_empty() || val.to_lowercase().contains(&needle))
        .cloned()
        .collect();
    if filtered.is_empty() {
        return None;
    }
    if s.tag_browser_sort_count {
        filtered.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
    }
    let expanded = !needle.is_empty() || s.tag_browser_expanded.contains(field);
    let field_toggle = field.to_owned();
    let kit = theme::kit_ref(p);
    let mut section_ctrl = rune_kit::Collapsible::new(title, expanded)
        .arrow_always()
        .trailing(muted(format!("{}", filtered.len()), p))
        .on_toggle(move |s: &mut State| {
            if !s.tag_browser_expanded.remove(&field_toggle) {
                s.tag_browser_expanded.insert(field_toggle.clone());
            }
        });

    if expanded {
        let show_all = !needle.is_empty() || s.tag_browser_show_all.contains(field);
        let limit = if show_all { filtered.len() } else { 40 };
        let manageable = matches!(field, "tags" | "authors" | "series" | "publisher");
        let mut items_col = col().w_full().gap(3.);
        for (idx, (val, count)) in filtered.iter().take(limit).enumerate() {
            let state = s.tag_filters.get(&(field.to_owned(), val.clone())).copied();
            let display = if field == "rating" {
                val.parse::<usize>()
                    .map(|n| "★".repeat(n))
                    .unwrap_or_else(|_| val.clone())
            } else if field.starts_with('#')
                && let Some(col_info) = s
                    .library
                    .as_ref()
                    .and_then(|l| l.custom_columns.iter().find(|c| c.key == field))
            {
                format_custom_display_value(col_info, std::slice::from_ref(val), None)
            } else {
                val.clone()
            };
            let prefix = match state {
                Some(true) => "+ ",
                Some(false) => "− ",
                None => "",
            };
            let f_owned = field.to_owned();
            let v_owned = val.clone();
            let f_ctx = field.to_owned();
            let v_ctx = val.clone();
            items_col = items_col.child(
                rune_kit::SidebarRow::new(format!("{prefix}{display}"))
                    .detail(format!("{count}"))
                    .selected(state.is_some())
                    .on_select(move |s: &mut State, _| {
                        if !s.busy {
                            s.toggle_tag_filter(&f_owned, &v_owned);
                        }
                    })
                    .build(kit)
                    .key(format!("tb-item-{field}-{idx}"))
                    .on_secondary_press(move |s: &mut State, press, tx| {
                        if s.busy {
                            return;
                        }
                        let mut menu = rune::PopupMenu::new()
                            .item(rune::PopupItem::new("include", "Include (+)"))
                            .item(rune::PopupItem::new("exclude", "Exclude (−)"))
                            .item(rune::PopupItem::new("clear", "Clear filter"));
                        if manageable {
                            menu = menu
                                .separator()
                                .item(rune::PopupItem::new("manage", "Rename or delete category…"));
                        }
                        let f_pick = f_ctx.clone();
                        let v_pick = v_ctx.clone();
                        tx.popup_menu(menu, press, move |s: &mut State, picked, _| {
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
                                "manage" => {
                                    s.open_tools();
                                    s.tools.open_manage_category(&f_pick, &v_pick);
                                }
                                _ => {}
                            }
                        });
                    }),
            );
        }
        if filtered.len() > 40 && needle.is_empty() {
            let f_more = field.to_owned();
            let more_label = if show_all {
                "Show fewer".to_owned()
            } else {
                format!("Show all ({})", filtered.len())
            };
            items_col = items_col.child(
                row().px(8.).pt(2.).child(
                    rune_kit::Button::new(&more_label)
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press(move |s: &mut State| {
                            if !s.tag_browser_show_all.remove(&f_more) {
                                s.tag_browser_show_all.insert(f_more.clone());
                            }
                        })
                        .build(kit)
                        .key(format!("tb-more-{field}")),
                ),
            );
        }
        section_ctrl = section_ctrl.child(items_col);
    }
    Some(section_ctrl.build(kit).key(format!("tb-sec-{field}")))
}

fn tag_browser(s: &State, lib: &crate::Library, p: Palette) -> El {
    let scoped = s.virtual_library_indices();
    let cats = lib.categories(&scoped);

    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(section("Tag browser", p).grow(1.));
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
                .build(theme::kit_ref(p))
                .key("tb-clear-filters"),
        );
    }

    let controls = row()
        .w_full()
        .gap(6.)
        .flex_wrap()
        .child(segmented_control(
            "tb-sort",
            "Sort categories",
            &["A–Z", "Count ↓"],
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

    let kit = theme::kit_ref(p);
    let filter_box = text_input_control(
        &s.tag_browser_filter,
        "Filter categories",
        "Filter categories…",
        p,
        !s.busy,
        |s: &mut State| &mut s.tag_browser_filter,
    )
    .leading_icon(kit.glyph.search)
    .on_focus_change(|s: &mut State, focused, _| s.set_input_focus("tb-filter", focused))
    .build(kit)
    .key("tb-filter");

    let mut inner = col().w_full().gap(6.).shrink_by(0.);

    let sections = [
        ("authors", "Authors", cats.authors.as_slice()),
        ("series", "Series", cats.series.as_slice()),
        ("tags", "Tags", cats.tags.as_slice()),
        ("publisher", "Publishers", cats.publishers.as_slice()),
        ("formats", "Formats", cats.formats.as_slice()),
        ("languages", "Languages", cats.languages.as_slice()),
        ("rating", "Rating", cats.ratings.as_slice()),
    ];
    let mut any = false;
    for (field, title, items) in sections {
        if let Some(sec) = tag_browser_section(s, field, title, items, p) {
            inner = inner.child(sec);
            any = true;
        }
    }
    for col_info in &lib.custom_columns {
        if let Some(items) = cats.custom.get(&col_info.key)
            && let Some(sec) = tag_browser_section(s, &col_info.key, &col_info.name, items, p)
        {
            inner = inner.child(sec);
            any = true;
        }
    }
    if !any {
        inner = inner.child(muted("No matching categories.", p));
    }
    let body = theme::with_scroll_bar(
        col()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(inner),
        p,
    );

    col()
        .key("tag-browser")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(12.)
        .gap(8.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .child(header)
        .child(filter_box)
        .child(controls)
        .child(muted(
            "Click: + include · − exclude · right-click for menu",
            p,
        ))
        .child(subtle_divider(p))
        .child(body)
}

fn open_columns_menu(s: &State, anchor: impl Into<rune::PopupAnchor>, tx: &mut rune::Tx) {
    let mut menu = rune::PopupMenu::new();
    for (id, title) in [
        ("series", "Series"),
        ("rating", "Rating"),
        ("format", "Format"),
        ("pubdate", "Published"),
        ("date", "Date added"),
        ("publisher", "Publisher"),
        ("tags", "Tags"),
        ("size", "Size"),
    ] {
        menu = menu.item(rune::PopupItem::new(id, title).checked(s.list_columns.contains(id)));
    }
    if let Some(lib) = &s.library
        && !lib.custom_columns.is_empty()
    {
        menu = menu.separator();
        for c in &lib.custom_columns {
            menu = menu.item(
                rune::PopupItem::new(&c.key, &c.name).checked(s.list_columns.contains(&c.key)),
            );
        }
    }
    tx.popup_menu(menu, anchor, |s: &mut State, picked, _| {
        if let Some(key) = picked
            && !s.list_columns.remove(key)
        {
            s.list_columns.insert(key.to_owned());
        }
    });
}

pub(crate) fn strip_html_description(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in raw.chars() {
        if ch == '<' {
            in_tag = true;
            tag.clear();
        } else if ch == '>' && in_tag {
            in_tag = false;
            let t = tag.trim().to_ascii_lowercase();
            if t.starts_with("br") || t == "/p" || t == "/div" || t == "/li" {
                out.push('\n');
            }
        } else if in_tag {
            tag.push(ch);
        } else {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    decoded
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_custom_display_value(
    col: &bindery_catalogue::library::CustomColumnSummary,
    vals: &[String],
    extra: Option<&std::collections::BTreeMap<String, Vec<String>>>,
) -> String {
    match col.kind.as_str() {
        "bool" => match vals.first().map(String::as_str) {
            Some("1" | "true" | "True") => "Yes".to_owned(),
            Some("0" | "false" | "False") => "No".to_owned(),
            Some(other) => other.to_owned(),
            None => String::new(),
        },
        "rating" => match vals.first().and_then(|s| s.parse::<f64>().ok()) {
            Some(n) if n > 0.0 => {
                let half_stars = n.round().clamp(0.0, 10.0) as usize;
                let full = half_stars / 2;
                let half = half_stars % 2;
                format!("{}{}", "★".repeat(full), if half == 1 { "½" } else { "" })
            }
            _ => String::new(),
        },
        "datetime" => vals
            .first()
            .map(|s| bindery_catalogue::display_date(s))
            .unwrap_or_default(),
        "comments" => vals
            .first()
            .map(|s| strip_html_description(s))
            .unwrap_or_default(),
        "series" => {
            let name = vals.first().map(String::as_str).unwrap_or_default();
            if name.is_empty() {
                return String::new();
            }
            let idx = extra
                .and_then(|e| e.get(&format!("{}_index", col.key)))
                .and_then(|v| v.first())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|n| {
                    if n.fract() == 0.0 {
                        format!("{n:.0}")
                    } else {
                        format!("{n}")
                    }
                });
            match idx {
                Some(i) => format!("{name} [{i}]"),
                None => name.to_owned(),
            }
        }
        _ => vals.join(&col.separator),
    }
}

fn book_column_text(lib: &crate::Library, book: &crate::Book, col_key: &str) -> String {
    match col_key {
        "pubdate" => book
            .extra
            .get("pubdate")
            .and_then(|v| v.first())
            .map(|s| bindery_catalogue::display_date(s))
            .unwrap_or_default(),
        "date" => book
            .extra
            .get("date")
            .and_then(|v| v.first())
            .map(|s| bindery_catalogue::display_date(s))
            .unwrap_or_default(),
        "publisher" => book
            .extra
            .get("publisher")
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_default(),
        "tags" => book.tags.join(", "),
        "size" => book
            .extra
            .get("size")
            .and_then(|v| v.first())
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .map(format_file_size)
            .unwrap_or_default(),
        custom if custom.starts_with('#') => book
            .extra
            .get(custom)
            .map(|v| {
                if let Some(col_info) = lib.custom_columns.iter().find(|c| c.key == custom) {
                    format_custom_display_value(col_info, v, Some(&book.extra))
                } else {
                    v.join(", ")
                }
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn open_book_context_menu(id: i64, s: &mut State, press: rune::PointerPress, tx: &mut rune::Tx) {
    if s.busy {
        return;
    }
    s.select(Some(id));
    let has_formats = s.book().is_some_and(|b| !b.formats.is_empty());
    let connected = s.devices.is_connected();
    let mut menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("view", "View in default app").enabled(has_formats))
        .item(rune::PopupItem::new("edit", "Edit metadata & cover"))
        .separator()
        .item(rune::PopupItem::new("convert", "Convert & add…").enabled(has_formats))
        .item(rune::PopupItem::new("embed", "Embed metadata").enabled(has_formats))
        .item(rune::PopupItem::new("save", "Save to disk…"))
        .item(rune::PopupItem::new("copy", "Copy to library…"))
        .item(rune::PopupItem::new("move", "Move to library…"))
        .item(rune::PopupItem::new("folder", "Reveal book folder"))
        .item(rune::PopupItem::new("copy-meta", "Copy book metadata"));
    if connected {
        menu = menu.item(rune::PopupItem::new(
            "send-device",
            "Send to connected reader",
        ));
    }
    menu = menu
        .separator()
        .item(rune::PopupItem::new("remove", "Remove from library…"));
    tx.popup_menu(menu, press, move |s: &mut State, picked, tx| {
        let Some(action) = picked else { return };
        match action {
            "view" => s.view_book(tx),
            "edit" => s.edit(),
            "convert" => {
                s.details_visible = true;
                s.conversion_visible = true;
            }
            "embed" => s.embed_metadata_for(vec![id]),
            "save" => s.save_to_disk(tx),
            "copy" => s.copy_books_to_library(tx, vec![id], false),
            "move" => s.copy_books_to_library(tx, vec![id], true),
            "folder" => s.open_book_folder(tx),
            "copy-meta" => s.copy_book_metadata(tx),
            "send-device" => s.send_current_to_connected(),
            "remove" => {
                s.details_visible = true;
                s.confirming_removal = true;
            }
            _ => {}
        }
    });
}

fn catalogue(s: &State, lib: &crate::Library, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let (series_w, rating_w, format_w) = if s.tag_browser_open {
        (110., 76., 72.)
    } else {
        (152., 76., 88.)
    };
    let show_series = s.list_columns.contains("series");
    let show_rating = s.list_columns.contains("rating");
    let show_format = s.list_columns.contains("format");
    let extra_cols: Vec<(String, String, f32)> = [
        ("pubdate", "Published", 92.),
        ("date", "Added", 92.),
        ("publisher", "Publisher", 116.),
        ("tags", "Tags", 128.),
        ("size", "Size", 76.),
    ]
    .into_iter()
    .filter(|(k, _, _)| s.list_columns.contains(*k))
    .map(|(k, l, w)| (k.to_owned(), l.to_owned(), w))
    .chain(
        lib.custom_columns
            .iter()
            .filter(|c| s.list_columns.contains(&c.key))
            .map(|c| (c.key.clone(), c.name.clone(), 104.)),
    )
    .collect();
    let device_connected = s.devices.is_connected();

    let page_items: Vec<usize> = s
        .matches
        .iter()
        .copied()
        .skip(s.page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .collect();

    let list = if s.matches.is_empty() {
        col()
            .key(format!("books-{}", s.page))
            .w_full()
            .grow(1.)
            .min_h(0.)
            .center()
            .padding(36.)
            .gap(6.)
            .child(title_sm(
                if lib.books.is_empty() {
                    "Your library is empty"
                } else {
                    "No matching books"
                },
                p,
            ))
            .child(
                muted(
                    if lib.books.is_empty() {
                        "Choose Add books, + Empty, or Import purchased in the top bar to bring books into this library."
                    } else {
                        "Try broadening your search query or clearing filters."
                    },
                    p,
                )
                .align(rune::Align::Center),
            )
    } else if s.cover_grid {
        let mut grid = row()
            .w_full()
            .padding(14.)
            .gap(12.)
            .flex_wrap()
            .shrink_by(0.);
        for &i in &page_items {
            let book = &lib.books[i];
            let id = book.id;
            let chosen = s.selected == Some(id);
            let checked = s.selected_books.contains(&id);
            let on_dev = device_connected && s.devices.book_on_device(book);
            let cover_el = if let Some(img) = s.grid_covers.get(&id) {
                el().w(120.)
                    .h(168.)
                    .radius(8.)
                    .fill(p.surface_container_highest)
                    .pixels_fit(img.pixels(), rune::SurfaceFit::Fit)
            } else {
                col()
                    .w(120.)
                    .h(168.)
                    .radius(8.)
                    .padding(10.)
                    .fill(p.surface_container_high)
                    .border(1., p.outline_variant)
                    .center()
                    .child(
                        text(&book.title)
                            .font(TextStyle::new(11.5, 620.))
                            .color(p.on_surface_variant)
                            .wrap()
                            .align(rune::Align::Center),
                    )
            };
            let author_line = if book.authors.is_empty() {
                "Unknown".to_owned()
            } else {
                book.authors.join(", ")
            };
            let mut card_item = col()
                .key(format!("book-{id}"))
                .role("button")
                .label(book.title.clone())
                .focusable(true)
                .focus_highlight(p.primary)
                .w(140.)
                .padding(10.)
                .gap(6.)
                .radius(12.)
                .fill(if chosen {
                    p.primary_container
                } else if checked {
                    p.secondary_container.alpha(0.55)
                } else {
                    p.surface_container_low
                })
                .border(
                    if chosen { 2. } else { 1. },
                    if chosen { p.primary } else { p.outline_variant },
                )
                .hover(if chosen {
                    p.primary_container
                } else {
                    p.surface_container_high
                })
                .child(cover_el)
                .child(
                    text(&book.title)
                        .font(TextStyle::new(12.5, 600.))
                        .color(if chosen {
                            p.on_primary_container
                        } else {
                            p.on_surface
                        })
                        .truncate(),
                )
                .child(
                    text(author_line)
                        .font(TextStyle::new(11., 440.))
                        .color(if chosen {
                            p.on_primary_container.alpha(0.8)
                        } else {
                            p.on_surface_variant
                        })
                        .truncate(),
                );
            if on_dev {
                card_item = card_item.child(badge("On device", BadgeTone::Success, p));
            }
            card_item = card_item
                .on_press_tx(move |s: &mut State, tx| {
                    if !s.busy {
                        let mods = tx.mods();
                        if mods.shift {
                            s.select_range_checked(id);
                        } else if mods.cmd || mods.ctrl {
                            s.toggle_book_checked(id);
                        } else {
                            s.select(Some(id));
                        }
                    }
                })
                .on_double_press_tx(move |s: &mut State, tx| {
                    if !s.busy {
                        s.select(Some(id));
                        s.view_book(tx);
                    }
                })
                .on_secondary_press(move |s: &mut State, press, tx| {
                    open_book_context_menu(id, s, press, tx);
                })
                .drag_out(move |s: &State| s.drag_item_for_book(id));
            grid = grid.child(card_item);
        }
        theme::with_scroll_bar(
            col()
                .key(format!("books-{}-grid", s.page))
                .w_full()
                .grow(1.)
                .min_h(80.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(col().w_full().shrink_by(0.).child(grid)),
            p,
        )
    } else {
        let mut table = rune_kit::Table::new(
            |s: &State| &s.book_table,
            |s: &mut State| &mut s.book_table,
            |s: &State| {
                s.matches
                    .len()
                    .saturating_sub(s.page * PAGE_SIZE)
                    .min(PAGE_SIZE)
            },
            |s: &State, i: usize| {
                if let Some(lib) = &s.library
                    && let Some(&idx) = s.matches.get(s.page * PAGE_SIZE + i)
                {
                    std::borrow::Cow::Owned(format!("book-{}", lib.books[idx].id))
                } else {
                    std::borrow::Cow::Owned(format!("book-row-{i}"))
                }
            },
        )
        .name("Library books")
        .zebra(true)
        .scroll_bar(true)
        .style(rune_kit::TableStyle {
            row_height: 54.0,
            header_height: 34.0,
            selected: p.primary_container,
            ..rune_kit::TableStyle::from_kit(kit)
        })
        .column(
            rune_kit::TableColumn::new("select", "")
                .label("Select")
                .width(40.)
                .min(40.)
                .max(40.)
                .align(rune::Align::Center)
                .resizable(false),
        )
        .column(
            rune_kit::TableColumn::new("title", "Title & Author")
                .flex(2.4)
                .min(200.)
                .sortable(),
        );
        if show_series {
            table = table.column(
                rune_kit::TableColumn::new("series", "Series")
                    .width(series_w)
                    .min(84.)
                    .sortable(),
            );
        }
        if show_rating {
            table = table.column(
                rune_kit::TableColumn::new("rating", "Rating")
                    .width(rating_w)
                    .min(64.)
                    .sortable(),
            );
        }
        for (col_key, col_label, col_w) in &extra_cols {
            let mut col_def = rune_kit::TableColumn::new(col_key.clone(), col_label.clone())
                .width(*col_w)
                .min(64.);
            if col_key == "date" {
                col_def = col_def.sortable();
            }
            if col_key == "size" {
                col_def = col_def.align(rune::Align::End);
            }
            table = table.column(col_def);
        }
        if show_format {
            table = table.column(
                rune_kit::TableColumn::new("format", "Format")
                    .width(format_w)
                    .min(68.)
                    .align(rune::Align::End)
                    .sortable(),
            );
        }
        table
            .cell(move |s: &State, i: usize, col_id: &str| {
                let Some(lib) = &s.library else {
                    return rune_kit::Cell::text("");
                };
                let Some(&idx) = s.matches.get(s.page * PAGE_SIZE + i) else {
                    return rune_kit::Cell::text("");
                };
                let book = &lib.books[idx];
                let id = book.id;
                let chosen = s.selected == Some(id);
                let title_color = if chosen {
                    p.on_primary_container
                } else {
                    p.on_surface
                };
                let sub_color = if chosen {
                    p.on_primary_container.alpha(0.82)
                } else {
                    p.on_surface_variant
                };
                match col_id {
                    "select" => rune_kit::Cell::el(theme::checkbox(
                        format!("select-book-{id}"),
                        format!("Select {}", book.title),
                        s.selected_books.contains(&id),
                        p,
                        !s.busy,
                        move |s: &mut State, tx| {
                            if tx.mods().shift {
                                s.select_range_checked(id);
                            } else {
                                s.toggle_book_checked(id);
                            }
                        },
                    )),
                    "title" => {
                        let author_line = if book.authors.is_empty() {
                            "Unknown author".to_string()
                        } else {
                            book.authors.join(" & ")
                        };
                        let mut title_block = col()
                            .w_full()
                            .min_w(0.)
                            .gap(2.)
                            .child(
                                text(&book.title)
                                    .font(TextStyle::new(13.5, if chosen { 640. } else { 580. }))
                                    .color(title_color)
                                    .truncate(),
                            )
                            .child(
                                text(author_line)
                                    .font(TextStyle::new(12., 430.))
                                    .color(sub_color)
                                    .truncate(),
                            );
                        let on_dev = device_connected && s.devices.book_on_device(book);
                        if s.devices.sync_marks.contains(&id) || on_dev {
                            let mut badges = row().pt(1.).gap(4.);
                            if on_dev {
                                badges = badges.child(badge("On device", BadgeTone::Success, p));
                            }
                            if s.devices.sync_marks.contains(&id) {
                                badges = badges.child(badge(
                                    "Reading status updated",
                                    BadgeTone::Tertiary,
                                    p,
                                ));
                            }
                            title_block = title_block.child(badges);
                        }
                        rune_kit::Cell::el(title_block)
                    }
                    "series" => {
                        if let Some(series_label) = format_series_label(book) {
                            rune_kit::Cell::text(series_label).color(sub_color)
                        } else {
                            rune_kit::Cell::text("—").color(sub_color.alpha(0.45))
                        }
                    }
                    "rating" => {
                        if let Some(stars) = format_rating_stars(book) {
                            rune_kit::Cell::text(stars).color(if chosen {
                                p.on_primary_container
                            } else {
                                p.primary
                            })
                        } else {
                            rune_kit::Cell::text("—").color(sub_color.alpha(0.4))
                        }
                    }
                    "format" => {
                        if let Some(first_fmt) = book.formats.first() {
                            let label = if book.formats.len() > 1 {
                                format!("{} +{}", first_fmt.name, book.formats.len() - 1)
                            } else {
                                first_fmt.name.clone()
                            };
                            rune_kit::Cell::el(badge(
                                label,
                                if chosen {
                                    BadgeTone::Primary
                                } else {
                                    BadgeTone::Subtle
                                },
                                p,
                            ))
                        } else {
                            rune_kit::Cell::text("—").color(sub_color.alpha(0.4))
                        }
                    }
                    other => {
                        let val = book_column_text(lib, book, other);
                        if val.is_empty() {
                            rune_kit::Cell::text("—").color(sub_color.alpha(0.4))
                        } else if other == "size" {
                            rune_kit::Cell::text(val).mono().color(sub_color)
                        } else {
                            rune_kit::Cell::text(val).color(sub_color)
                        }
                    }
                }
            })
            .row(|s: &State, i: usize, r: El| {
                let Some(lib) = &s.library else { return r };
                let Some(&idx) = s.matches.get(s.page * PAGE_SIZE + i) else {
                    return r;
                };
                let id = lib.books[idx].id;
                r.on_secondary_press(move |s: &mut State, press, tx| {
                    open_book_context_menu(id, s, press, tx);
                })
                .drag_out(move |s: &State| s.drag_item_for_book(id))
            })
            .on_sort(|s: &mut State, col_id: &str, dir: rune_kit::SortDir, _| {
                if s.busy {
                    return;
                }
                let col_idx = match col_id {
                    "title" => 0,
                    "author" => 1,
                    "series" => 2,
                    "date" => 3,
                    "rating" => 4,
                    "format" => 5,
                    _ => return,
                };
                let desc = if col_idx != s.order && matches!(col_idx, 3 | 4) {
                    true
                } else {
                    dir == rune_kit::SortDir::Descending
                };
                s.set_sort(col_idx, desc);
            })
            .on_select(|s: &mut State, row_id: &str, tx: &mut rune::Tx| {
                if s.busy {
                    return;
                }
                if let Some(id) = row_id
                    .strip_prefix("book-")
                    .and_then(|n| n.parse::<i64>().ok())
                {
                    let mods = tx.mods();
                    if mods.shift {
                        s.select_range_checked(id);
                    } else if mods.cmd || mods.ctrl {
                        s.toggle_book_checked(id);
                    } else {
                        s.select(Some(id));
                    }
                }
            })
            .on_open(|s: &mut State, row_id: &str, tx: &mut rune::Tx| {
                if s.busy {
                    return;
                }
                if let Some(id) = row_id
                    .strip_prefix("book-")
                    .and_then(|n| n.parse::<i64>().ok())
                {
                    s.select(Some(id));
                    s.view_book(tx);
                }
            })
            .on_header_secondary_press(|s: &mut State, _col_id: &str, press, tx| {
                if !s.busy {
                    open_columns_menu(s, press, tx);
                }
            })
            .build(s, kit)
            .grow(1.)
            .min_h(80.)
    };

    let from = if s.matches.is_empty() {
        0
    } else {
        s.page * PAGE_SIZE + 1
    };
    let to = ((s.page + 1) * PAGE_SIZE).min(s.matches.len());

    let tb_label = if s.tag_filters.is_empty() {
        "Tag browser".to_string()
    } else {
        format!("Tag browser ({})", s.tag_filters.len())
    };
    let sort_labels = ["Title", "Author", "Series", "Date", "Rating", "Format"];
    let current_sort = sort_labels[s.order.min(sort_labels.len() - 1)];
    let mut filter_bar = row()
        .key("catalogue-filter-bar")
        .w_full()
        .center_y()
        .flex_wrap()
        .px(14.)
        .py(10.)
        .gap(8.)
        .fill(p.surface_container_low)
        .child(
            rune_kit::Button::new(&tb_label)
                .variant(if s.tag_browser_open || !s.tag_filters.is_empty() {
                    rune_kit::ButtonVariant::Neutral
                } else {
                    rune_kit::ButtonVariant::Outline
                })
                .control_size(rune_kit::ControlSize::Regular)
                .pressed(s.tag_browser_open || !s.tag_filters.is_empty())
                .disabled(s.busy)
                .on_press(|s: &mut State| s.tag_browser_open = !s.tag_browser_open)
                .build(kit)
                .key("toggle-tag-browser"),
        )
        .child(
            text_input_control(
                &s.query,
                "Filter books",
                "Search title, author, tag, series, or format…",
                p,
                true,
                |s: &mut State| &mut s.query,
            )
            .leading_icon(theme::kit_ref(p).glyph.search)
            .on_focus_change(|s: &mut State, focused, _| s.set_input_focus("search", focused))
            .on_change(|s: &mut State, _| s.filter())
            .build(theme::kit_ref(p))
            .key("search")
            .grow(1.)
            .min_w(200.),
        );
    if !s.query.text.is_empty() {
        filter_bar = filter_bar
            .child(button("clear-search", "×", p, !s.busy, |s, _| {
                s.query = rune::TextEdit::new("");
                s.page = 0;
                s.filter();
            }))
            .child(button("quick-save-search", "+ Save", p, !s.busy, |s, _| {
                let q = s.query.text.clone();
                s.open_tools();
                s.tools.open_saved_searches_tab(&q);
            }));
    }
    if !lib.saved_searches.is_empty() {
        filter_bar = filter_bar.child(
            rune_kit::Button::new("Saved…")
                .variant(if s.saved_searches_open {
                    rune_kit::ButtonVariant::Neutral
                } else {
                    rune_kit::ButtonVariant::Outline
                })
                .control_size(rune_kit::ControlSize::Regular)
                .pressed(s.saved_searches_open)
                .disabled(s.busy)
                .on_press(|s: &mut State| s.saved_searches_open = !s.saved_searches_open)
                .build(kit)
                .key("toggle-saved-searches"),
        );
    }
    if device_connected {
        filter_bar = filter_bar.child(
            rune_kit::Button::new("On device")
                .variant(if s.on_device_only {
                    rune_kit::ButtonVariant::Neutral
                } else {
                    rune_kit::ButtonVariant::Outline
                })
                .control_size(rune_kit::ControlSize::Regular)
                .pressed(s.on_device_only)
                .disabled(s.busy)
                .on_press(|s: &mut State| {
                    s.on_device_only = !s.on_device_only;
                    s.filter();
                })
                .build(kit)
                .key("filter-on-device"),
        );
    }
    let sort_select = rune_kit::Select::new("sort-library", &sort_labels)
        .label("Sort books by")
        .current(Some(current_sort))
        .appearance(rune_kit::SelectAppearance::Field)
        .width(108.)
        .open(s.sort_select_open)
        .disabled(s.busy)
        .on_toggle(|s: &mut State| s.sort_select_open = !s.sort_select_open)
        .on_close(|s: &mut State| s.sort_select_open = false)
        .on_choose(|s: &mut State, picked: &str, _| {
            s.sort_select_open = false;
            if let Some(idx) = ["Title", "Author", "Series", "Date", "Rating", "Format"]
                .iter()
                .position(|&l| l == picked)
            {
                s.set_sort(idx, matches!(idx, 3 | 4));
            }
        })
        .build(kit, overlays);
    filter_bar = filter_bar
        .child(sort_select)
        .child(
            button(
                "sort-direction",
                if s.sort_desc { "↓" } else { "↑" },
                p,
                !s.busy,
                |s, _| {
                    s.sort_desc = !s.sort_desc;
                    s.sync_book_table_sort();
                    s.filter();
                },
            )
            .help("Toggle sort direction"),
        )
        .child(segmented_control(
            "view-mode",
            "Catalogue layout",
            &["List", "Grid"],
            usize::from(s.cover_grid),
            p,
            !s.busy,
            |s, idx, _| {
                let grid = idx == 1;
                if s.cover_grid != grid {
                    s.cover_grid = grid;
                    s.refresh_grid_covers();
                }
            },
        ));
    if !s.cover_grid {
        filter_bar = filter_bar.child(button(
            "choose-columns",
            "Columns…",
            p,
            !s.busy,
            |s, tx| open_columns_menu(s, "choose-columns", tx),
        ));
    }
    filter_bar = filter_bar
        .child(tonal_button(
            "find-book-text",
            "Find in book text",
            p,
            !s.busy,
            |s, _| {
                s.full_text = Some(Default::default());
                s.message.clear();
            },
        ))
        .child(button(
            "open-annotations",
            "Annotations",
            p,
            !s.busy,
            |s, _| s.open_annotations(None),
        ))
        .child(
            rune_kit::Button::new("Details")
                .variant(if s.details_visible {
                    rune_kit::ButtonVariant::Neutral
                } else {
                    rune_kit::ButtonVariant::Outline
                })
                .control_size(rune_kit::ControlSize::Regular)
                .pressed(s.details_visible)
                .disabled(s.busy)
                .on_press(|s: &mut State| s.details_visible = !s.details_visible)
                .build(kit)
                .key("toggle-details-pane"),
        );

    let footer = row()
        .key("catalogue-footer")
        .w_full()
        .center_y()
        .px(14.)
        .py(8.)
        .gap(6.)
        .fill(p.surface_container_low)
        .child(
            muted(
                format!("Showing {from}–{to} of {} books", s.matches.len()),
                p,
            )
            .grow(1.),
        )
        .child({
            let all_visible_selected = !s.matches.is_empty()
                && s.matches
                    .iter()
                    .all(|&i| s.selected_books.contains(&lib.books[i].id));
            button(
                "select-all-books",
                if all_visible_selected {
                    "Clear selection"
                } else {
                    "Select all"
                },
                p,
                !s.busy && !s.matches.is_empty(),
                move |s, _| {
                    if all_visible_selected {
                        s.clear_selection();
                    } else {
                        s.select_all_matching();
                    }
                },
            )
        })
        .child(button(
            "prev",
            "Previous",
            p,
            !s.busy && s.page > 0,
            |s, _| s.change_page(s.page.saturating_sub(1)),
        ))
        .child(button(
            "next",
            "Next",
            p,
            !s.busy && to < s.matches.len(),
            |s, _| s.change_page(s.page + 1),
        ));

    let mut card_box = surface_card(p)
        .h_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .child(filter_bar)
        .child(subtle_divider(p).key("div-after-filter"));

    if s.saved_searches_open && !lib.saved_searches.is_empty() {
        let mut ss_row = row()
            .key("saved-searches-bar")
            .w_full()
            .center_y()
            .px(14.)
            .py(6.)
            .gap(6.)
            .flex_wrap()
            .fill(p.surface_container_low)
            .child(muted("Saved searches:", p));
        for (name, expr) in &lib.saved_searches {
            let apply = expr.clone();
            let active = s.query.text.trim() == expr.trim();
            ss_row = ss_row.child(
                rune_kit::Button::new(name)
                    .variant(if active {
                        rune_kit::ButtonVariant::Neutral
                    } else {
                        rune_kit::ButtonVariant::Outline
                    })
                    .control_size(rune_kit::ControlSize::Small)
                    .pressed(active)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        s.query = rune::TextEdit::new(&apply);
                        s.page = 0;
                        s.saved_searches_open = false;
                        s.filter();
                    })
                    .build(kit)
                    .key(format!("quick-ss-{name}")),
            );
        }
        card_box = card_box
            .child(ss_row)
            .child(subtle_divider(p).key("div-after-ss"));
    }

    if !lib.virtual_libraries.is_empty() || s.active_virtual_library.is_some() {
        let vl_names: Vec<String> = lib.virtual_libraries.keys().cloned().collect();
        let mut vl_labels: Vec<&str> = Vec::with_capacity(vl_names.len() + 1);
        vl_labels.push("All books");
        for name in &vl_names {
            vl_labels.push(name.as_str());
        }
        let active_vl_idx = s
            .active_virtual_library
            .as_deref()
            .and_then(|active| vl_names.iter().position(|n| n == active).map(|i| i + 1))
            .unwrap_or(0);
        let vl_names_pick = vl_names.clone();
        let vl_row = row()
            .key("vl-bar")
            .w_full()
            .center_y()
            .px(14.)
            .py(6.)
            .gap(8.)
            .flex_wrap()
            .fill(p.surface_container_low)
            .child(muted("Virtual library:", p))
            .child(segmented_tabs(
                "vl-tabs",
                "Virtual library",
                &vl_labels,
                active_vl_idx,
                p,
                !s.busy,
                move |s, idx, _| {
                    s.active_virtual_library = if idx == 0 {
                        None
                    } else {
                        vl_names_pick.get(idx - 1).cloned()
                    };
                    s.filter();
                },
            ))
            .child(button("vl-manage", "Manage…", p, !s.busy, |s, _| {
                let q = s.query.text.clone();
                s.open_tools();
                s.tools.open_virtual_libraries_tab(&q);
            }));
        card_box = card_box
            .child(vl_row)
            .child(subtle_divider(p).key("div-after-vl"));
    }

    if !s.selected_books.is_empty() {
        let n = s.selected_books.len();
        let mut actions_row = row()
            .w_full()
            .center_y()
            .gap(8.)
            .flex_wrap()
            .child(badge(format!("{n} selected"), BadgeTone::Accent, p))
            .child(tonal_button(
                "bulk-edit-selected",
                "Bulk edit…",
                p,
                !s.busy,
                |s, _| s.open_bulk_editor(),
            ));
        if n >= 2 {
            actions_row = actions_row.child(button(
                "bulk-merge-selected",
                "Merge…",
                p,
                !s.busy,
                |s, _| {
                    s.confirming_merge = !s.confirming_merge;
                    s.confirming_bulk_removal = false;
                    s.bulk_convert_visible = false;
                },
            ));
        }
        actions_row = actions_row
            .child(button(
                "bulk-convert-toggle",
                "Convert…",
                p,
                !s.busy,
                |s, _| {
                    s.bulk_convert_visible = !s.bulk_convert_visible;
                    s.confirming_bulk_removal = false;
                    s.confirming_merge = false;
                },
            ))
            .child(button(
                "bulk-embed-metadata",
                "Embed metadata",
                p,
                !s.busy,
                |s, _| {
                    let ids: Vec<i64> = s.selected_books.iter().copied().collect();
                    s.embed_metadata_for(ids);
                },
            ))
            .child(button(
                "bulk-copy-library",
                "Copy to library…",
                p,
                !s.busy,
                |s, tx| {
                    let ids: Vec<i64> = s.selected_books.iter().copied().collect();
                    s.copy_books_to_library(tx, ids, false);
                },
            ))
            .child(button(
                "bulk-move-library",
                "Move to library…",
                p,
                !s.busy,
                |s, tx| {
                    let ids: Vec<i64> = s.selected_books.iter().copied().collect();
                    s.copy_books_to_library(tx, ids, true);
                },
            ))
            .child(button(
                "bulk-save-selected",
                "Save to disk…",
                p,
                !s.busy,
                |s, tx| s.bulk_save_to_disk(tx),
            ))
            .child(button(
                "bulk-send-device",
                "Send to device…",
                p,
                !s.busy,
                |s, _| {
                    s.tools_visible = false;
                    s.protected = Default::default();
                    s.show_devices();
                },
            ))
            .child(danger_button(
                "bulk-remove-selected",
                "Remove…",
                p,
                !s.busy,
                false,
                |s, _| {
                    s.confirming_bulk_removal = !s.confirming_bulk_removal;
                    s.confirming_merge = false;
                    s.bulk_convert_visible = false;
                },
            ))
            .child(el().key("bulk-bar-spacer").grow(1.))
            .child(button(
                "bulk-clear-selection",
                "Clear",
                p,
                !s.busy,
                |s, _| s.clear_selection(),
            ));
        let mut bulk_bar = col()
            .key("bulk-actions-bar")
            .w_full()
            .px(14.)
            .py(8.)
            .gap(8.)
            .fill(p.secondary_container.alpha(0.55))
            .child(actions_row);
        if s.confirming_merge && n >= 2 {
            let target_title = s
                .merge_target_id()
                .and_then(|tid| lib.books.iter().find(|b| b.id == tid))
                .map(|b| b.title.as_str())
                .unwrap_or("target book");
            bulk_bar = bulk_bar.child(
                row()
                    .key("bulk-confirm-merge")
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .flex_wrap()
                    .padding(8.)
                    .radius(8.)
                    .fill(p.primary_container)
                    .child(
                        text(format!("Merge {n} selected books into “{target_title}”?"))
                            .font(TextStyle::new(12.5, 560.))
                            .color(p.on_primary_container)
                            .grow(1.),
                    )
                    .child(filled_button(
                        "bulk-merge-delete",
                        "Merge & trash others",
                        p,
                        !s.busy,
                        |s, _| s.merge_selected_books(true),
                    ))
                    .child(button(
                        "bulk-merge-keep",
                        "Merge & keep others",
                        p,
                        !s.busy,
                        |s, _| s.merge_selected_books(false),
                    ))
                    .child(button("bulk-merge-cancel", "Cancel", p, !s.busy, |s, _| {
                        s.confirming_merge = false;
                    })),
            );
        }
        if s.bulk_convert_visible {
            let options: Vec<rune_kit::ComboboxOption> =
                ordered_output_formats(&s.tools.prefs.output_format)
                    .into_iter()
                    .map(|ext| rune_kit::ComboboxOption::new(ext, ext.to_uppercase()))
                    .collect();
            let combo = rune_kit::Combobox::new(
                "bulk-convert-target",
                &s.bulk_convert_combo,
                &options,
                |s: &mut State| &mut s.bulk_convert_combo,
            )
            .label("Bulk conversion target format")
            .placeholder("Choose target format…")
            .search_placeholder("Search 28 formats…")
            .width(220.)
            .disabled(s.busy)
            .on_choose(|s: &mut State, picked: &str, _| {
                if let Some(&ext) = bindery_formats::OUTPUT_FORMATS
                    .iter()
                    .find(|&&f| f.eq_ignore_ascii_case(picked))
                {
                    s.bulk_convert_and_add(ext);
                }
            })
            .build(kit, overlays)
            .on_focus_within_change(|s: &mut State, focused, _| {
                s.set_input_focus("bulk-convert-target", focused)
            });
            bulk_bar = bulk_bar.child(
                row()
                    .key("bulk-convert-bar")
                    .w_full()
                    .gap(8.)
                    .center_y()
                    .child(muted("Convert & attach format:", p))
                    .child(combo),
            );
        }
        if s.confirming_bulk_removal {
            bulk_bar = bulk_bar.child(
                row()
                    .key("bulk-confirm-remove")
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .padding(8.)
                    .radius(8.)
                    .fill(p.error_container)
                    .child(
                        text(format!("Move {n} selected books to the library trash?"))
                            .font(TextStyle::new(12.5, 560.))
                            .color(p.on_error_container)
                            .grow(1.),
                    )
                    .child(danger_button(
                        "bulk-confirm-remove-yes",
                        "Remove selected",
                        p,
                        !s.busy,
                        true,
                        |s, _| s.bulk_remove_selected(),
                    ))
                    .child(button(
                        "bulk-confirm-remove-no",
                        "Cancel",
                        p,
                        !s.busy,
                        |s, _| s.confirming_bulk_removal = false,
                    )),
            );
        }
        card_box = card_box
            .child(bulk_bar)
            .child(subtle_divider(p).key("div-after-bulk"));
    }

    card_box
        .child(list)
        .child(subtle_divider(p).key("div-before-footer"))
        .child(footer)
}

fn details(s: &State, lib: &crate::Library, p: Palette, overlays: &mut Vec<El>) -> El {
    if let Some(pane) = &s.attachments {
        return crate::attachments::view(s, pane, p);
    }
    let outer_panel = col()
        .key("details")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(16.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let Some(book) = s.book() else {
        return theme::with_scroll_bar(
            outer_panel.center().child(
                muted(
                    "Select a book from your library to view its formats, metadata, and actions.",
                    p,
                )
                .align(rune::Align::Center),
            ),
            p,
        );
    };
    let mut panel = col().w_full().gap(12.).shrink_by(0.);

    let cover_thumb = if let Some(cover) = &s.cover {
        col()
            .key("cover-preview-trigger")
            .role("button")
            .label("Preview cover full size")
            .focusable(true)
            .focus_highlight(p.primary)
            .w(88.)
            .h(132.)
            .radius(8.)
            .fill(p.surface_container_highest)
            .border(1., p.outline_variant)
            .shadow(2., 8., p.shadow)
            .on_press(|s: &mut State| s.open_cover_lightbox())
            .child(
                el().key("cover")
                    .role("img")
                    .label("Book cover")
                    .w(88.)
                    .h(132.)
                    .radius(8.)
                    .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit),
            )
    } else {
        col()
            .w(88.)
            .h(132.)
            .radius(8.)
            .fill(p.surface_container_high)
            .border(1., p.outline_variant)
            .center()
            .padding(8.)
            .child(
                text("No cover")
                    .font(TextStyle::new(11., 500.))
                    .color(p.on_surface_variant),
            )
    };

    let mut hero_meta = col().grow(1.).min_w(0.).gap(5.).child(
        text(&book.title)
            .font(TextStyle::new(17.5, 650.))
            .color(p.on_surface)
            .wrap(),
    );

    let kit = theme::kit_ref(p);
    if book.authors.is_empty() {
        hero_meta = hero_meta.child(muted("Unknown author", p));
    } else {
        let mut authors_row = row().w_full().gap(4.).flex_wrap();
        for (i, author) in book.authors.iter().enumerate() {
            let a = author.clone();
            authors_row = authors_row.child(
                rune_kit::Button::new(author)
                    .variant(rune_kit::ButtonVariant::GhostMuted)
                    .control_size(rune_kit::ControlSize::Mini)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| s.filter_by_field("authors", &a))
                    .build(kit)
                    .key(format!("detail-author-{i}"))
                    .label(format!("Filter by author {author}")),
            );
        }
        hero_meta = hero_meta.child(authors_row);
    }

    if let (Some(series_raw), Some(series_label)) = (&book.series, format_series_label(book)) {
        let sr = series_raw.clone();
        hero_meta = hero_meta.child(
            rune_kit::Button::new(series_label)
                .variant(rune_kit::ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Mini)
                .disabled(s.busy)
                .on_press(move |s: &mut State| s.filter_by_field("series", &sr))
                .build(kit)
                .key("detail-series")
                .label(format!("Filter by series {series_raw}")),
        );
    }
    if let Some(pub_name) = book.extra.get("publisher").and_then(|v| v.first()) {
        let pn = pub_name.clone();
        hero_meta = hero_meta.child(
            rune_kit::Button::new(pub_name)
                .variant(rune_kit::ButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Mini)
                .disabled(s.busy)
                .on_press(move |s: &mut State| s.filter_by_field("publisher", &pn))
                .build(kit)
                .key("detail-publisher")
                .label(format!("Filter by publisher {pub_name}")),
        );
    }
    if let Some(stars) = format_rating_stars(book) {
        hero_meta = hero_meta.child(text(stars).font(TextStyle::new(13., 600.)).color(p.primary));
    }
    if !book.tags.is_empty() {
        let mut tags = row().w_full().gap(4.).pt(2.).flex_wrap();
        let limit = if s.details_tags_expanded {
            book.tags.len()
        } else {
            8
        };
        for (i, tag) in book.tags.iter().take(limit).enumerate() {
            let t = tag.clone();
            tags = tags.child(
                rune_kit::Button::new(tag)
                    .variant(rune_kit::ButtonVariant::Neutral)
                    .control_size(rune_kit::ControlSize::Mini)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| s.filter_by_field("tags", &t))
                    .build(kit)
                    .key(format!("detail-tag-{i}"))
                    .label(format!("Filter by tag {tag}")),
            );
        }
        if book.tags.len() > 8 {
            let more_label = if s.details_tags_expanded {
                "Show fewer".to_owned()
            } else {
                format!("+{} more", book.tags.len() - 8)
            };
            tags = tags.child(
                rune_kit::Button::new(&more_label)
                    .variant(rune_kit::ButtonVariant::Outline)
                    .control_size(rune_kit::ControlSize::Mini)
                    .on_press(|s: &mut State| s.details_tags_expanded = !s.details_tags_expanded)
                    .build(kit)
                    .key("detail-tags-toggle"),
            );
        }
        hero_meta = hero_meta.child(tags);
    }

    panel = panel.child(row().w_full().gap(14.).child(cover_thumb).child(hero_meta));

    if !book.formats.is_empty() {
        panel = panel.child(
            row()
                .w_full()
                .gap(8.)
                .child(
                    filled_button("view-book", "View", p, !s.busy, |s, tx| s.view_book(tx))
                        .grow(1.),
                )
                .child(
                    tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
                ),
        );
    } else {
        panel = panel
            .child(
                row().w_full().child(
                    tonal_button("metadata", "Edit metadata & cover", p, !s.busy, |s, _| {
                        s.edit()
                    })
                    .grow(1.),
                ),
            )
            .child(muted("No ebook formats attached yet.", p));
    }
    if let Some(dev_name) = s.devices.connected_label() {
        let on_dev = s.devices.book_on_device(book);
        let send_label = if on_dev {
            format!("Re-send to {dev_name}")
        } else {
            format!("Send to {dev_name}")
        };
        panel = panel.child(
            row().w_full().child(
                tonal_button("detail-send-device", &send_label, p, !s.busy, |s, _| {
                    s.send_current_to_connected()
                })
                .grow(1.),
            ),
        );
    }

    // Rich book details (publication date, languages, identifiers, custom columns, description)
    let mut info_rows = Vec::<(String, String)>::new();
    if let Some(pd) = book
        .extra
        .get("pubdate")
        .and_then(|v| v.first())
        .map(|s| bindery_catalogue::display_date(s))
        .filter(|s| !s.is_empty())
    {
        info_rows.push(("Published".into(), pd));
    }
    if let Some(added) = book
        .extra
        .get("date")
        .and_then(|v| v.first())
        .map(|s| bindery_catalogue::display_date(s))
        .filter(|s| !s.is_empty())
    {
        info_rows.push(("Added".into(), added));
    }
    if let Some(bytes) = book
        .extra
        .get("size")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
    {
        info_rows.push(("Size".into(), format_file_size(bytes)));
    }
    if let Some(langs) = book.extra.get("languages").filter(|v| !v.is_empty()) {
        info_rows.push(("Languages".into(), langs.join(", ")));
    }
    if let Some(ids) = book.extra.get("identifiers").filter(|v| !v.is_empty()) {
        info_rows.push(("Identifiers".into(), ids.join(", ")));
    }
    for c in &lib.custom_columns {
        if let Some(vals) = book.extra.get(&c.key).filter(|v| !v.is_empty()) {
            let formatted = format_custom_display_value(c, vals, Some(&book.extra));
            if !formatted.is_empty() {
                info_rows.push((c.name.clone(), formatted));
            }
        }
    }
    let desc = book
        .extra
        .get("comments")
        .and_then(|v| v.first())
        .map(|raw| strip_html_description(raw))
        .filter(|s| !s.is_empty());

    if !info_rows.is_empty() || desc.is_some() {
        let mut meta_box = col()
            .key("detail-extra-meta")
            .w_full()
            .gap(6.)
            .child(subtle_divider(p))
            .child(section("Book details", p));
        for (k, v) in info_rows {
            meta_box = meta_box.child(
                row()
                    .w_full()
                    .gap(8.)
                    .child(
                        text(format!("{k}:"))
                            .font(TextStyle::new(12., 600.))
                            .color(p.on_surface_variant),
                    )
                    .child(
                        text(v)
                            .font(TextStyle::new(12., 440.))
                            .color(p.on_surface)
                            .wrap()
                            .grow(1.),
                    ),
            );
        }
        if let Some(text_body) = desc {
            let char_count = text_body.chars().count();
            let long = char_count > 240;
            let shown = if long && !s.details_description_expanded {
                let prefix: String = text_body.chars().take(240).collect();
                format!("{prefix}…")
            } else {
                text_body
            };
            meta_box = meta_box.child(
                text(shown)
                    .font(TextStyle::new(12.5, 430.))
                    .color(p.on_surface_variant)
                    .wrap(),
            );
            if long {
                meta_box = meta_box.child(
                    row().key("detail-desc-toggle").child(
                        rune_kit::Button::new(if s.details_description_expanded {
                            "Show less"
                        } else {
                            "Show full description"
                        })
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .on_press(|s: &mut State| {
                            s.details_description_expanded = !s.details_description_expanded
                        })
                        .build(kit)
                        .key("toggle-detail-desc"),
                    ),
                );
            }
        }
        panel = panel.child(meta_box);
    }

    panel = panel
        .child(subtle_divider(p))
        .child(section("Formats & conversion", p));
    if !book.formats.is_empty() {
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        let fmt_labels: Vec<&str> = book.formats.iter().map(|f| f.name.as_str()).collect();
        let formats = segmented_control(
            "detail-formats",
            "Book format",
            &fmt_labels,
            fmt_idx,
            p,
            !s.busy,
            |s, idx, _| s.format = idx,
        );
        let selected_fmt = book
            .formats
            .get(fmt_idx)
            .map(|f| f.name.as_str())
            .unwrap_or_default();
        let convertible = bindery_formats::INPUT_FORMATS
            .iter()
            .any(|ext| ext.eq_ignore_ascii_case(selected_fmt));

        panel = panel.child(formats).child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    button(
                        "convert-library",
                        "Convert & add…",
                        p,
                        !s.busy && convertible,
                        |s, _| s.conversion_visible = !s.conversion_visible,
                    )
                    .grow(1.),
                )
                .child(
                    button(
                        "convert",
                        "Convert to file…",
                        p,
                        !s.busy && convertible,
                        |s, tx| s.convert(tx),
                    )
                    .grow(1.),
                ),
        );
        if !convertible && !selected_fmt.is_empty() {
            panel = panel.child(
                row()
                    .key("convert-disabled-note")
                    .child(muted("This format cannot be converted.", p)),
            );
        }
        if s.conversion_visible && convertible {
            let kit = theme::kit_ref(p);
            let options: Vec<rune_kit::ComboboxOption> =
                ordered_output_formats(&s.tools.prefs.output_format)
                    .into_iter()
                    .map(|ext| {
                        let exists = book
                            .formats
                            .iter()
                            .any(|f| f.name.eq_ignore_ascii_case(ext));
                        let mut opt = rune_kit::ComboboxOption::new(ext, ext.to_uppercase());
                        if exists {
                            opt.detail = "Exists (overwrite)".to_owned();
                        }
                        opt
                    })
                    .collect();
            let existing_formats: Vec<String> =
                book.formats.iter().map(|f| f.name.clone()).collect();
            let combo = rune_kit::Combobox::new(
                "convert-target",
                &s.convert_target_combo,
                &options,
                |s: &mut State| &mut s.convert_target_combo,
            )
            .label("Target format")
            .placeholder("Choose format to convert & attach…")
            .search_placeholder("Search 28 output formats…")
            .width(260.)
            .disabled(s.busy)
            .on_choose(move |s: &mut State, picked: &str, _| {
                if let Some(&ext) = bindery_formats::OUTPUT_FORMATS
                    .iter()
                    .find(|&&f| f.eq_ignore_ascii_case(picked))
                {
                    let exists = existing_formats.iter().any(|f| f.eq_ignore_ascii_case(ext));
                    s.attach_conversion(ext, exists);
                }
            })
            .build(kit, overlays)
            .on_focus_within_change(|s: &mut State, focused, _| {
                s.set_input_focus("convert-target", focused)
            });
            panel = panel.child(
                surface_card(p)
                    .key("conversion-panel")
                    .padding(12.)
                    .gap(8.)
                    .child(section("Choose target format", p))
                    .child(combo)
                    .child(subtle_divider(p))
                    .child(crate::conversion_settings::view(s, p)),
            );
        }
    }

    // Format attachment / removal row (grouped inside Formats & conversion)
    if let Some(change) = &s.format_change {
        panel = panel.child(
            col()
                .key("format-change-box")
                .w_full()
                .gap(8.)
                .child(
                    row().w_full().child(
                        button("attach-format", "Add format…", p, !s.busy, |s, tx| {
                            s.attach_format(tx)
                        })
                        .grow(1.),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .padding(12.)
                        .gap(8.)
                        .radius(10.)
                        .fill(p.error_container)
                        .border(1., p.error.alpha(0.35))
                        .child(
                            text(change.question())
                                .font(TextStyle::new(13., 560.))
                                .color(p.on_error_container)
                                .wrap(),
                        )
                        .child(
                            row()
                                .gap(6.)
                                .child(button("format-cancel", "Cancel", p, !s.busy, |s, _| {
                                    s.format_change = None
                                }))
                                .child(danger_button(
                                    "format-confirm",
                                    "Confirm",
                                    p,
                                    !s.busy,
                                    true,
                                    |s, _| s.finish_format_change(),
                                )),
                        ),
                ),
        );
    } else {
        let mut fmt_row = row().key("format-actions-row").w_full().gap(6.).child(
            button("attach-format", "Add format…", p, !s.busy, |s, tx| {
                s.attach_format(tx)
            })
            .grow(1.),
        );
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        if let Some(format) = book.formats.get(fmt_idx) {
            let fmt = format.name.clone();
            fmt_row = fmt_row.child(
                button("remove-format", "Remove format", p, !s.busy, move |s, _| {
                    if let (Some(root), Some(id)) = (s.root(), s.selected) {
                        s.format_change = Some(crate::attachments::FormatChange::Remove {
                            root,
                            id,
                            fmt: fmt.clone(),
                        });
                    }
                })
                .grow(1.),
            );
        }
        panel = panel.child(fmt_row);
    }

    panel = panel
        .child(subtle_divider(p))
        .child(section("Files & export", p));

    // Export row
    let mut export_row = row().w_full().gap(6.).child(
        button("save-to-disk", "Save to disk…", p, !s.busy, |s, tx| {
            s.save_to_disk(tx)
        })
        .grow(1.),
    );
    if !book.formats.is_empty() {
        export_row = export_row.child(
            button("export-copy", "Save a copy…", p, !s.busy, |s, tx| {
                s.export_copy(tx)
            })
            .grow(1.),
        );
    }
    panel = panel.child(export_row);

    let book_id = book.id;
    let has_embeddable = !book.formats.is_empty();
    panel = panel.child(
        row()
            .w_full()
            .gap(6.)
            .child(
                button(
                    "embed-metadata",
                    "Embed metadata",
                    p,
                    !s.busy && has_embeddable,
                    move |s, _| s.embed_metadata_for(vec![book_id]),
                )
                .grow(1.),
            )
            .child(
                button(
                    "copy-to-library",
                    "Copy to library…",
                    p,
                    !s.busy,
                    move |s, tx| s.copy_books_to_library(tx, vec![book_id], false),
                )
                .grow(1.),
            ),
    );
    panel = panel.child(
        row()
            .w_full()
            .gap(6.)
            .child(
                button(
                    "move-to-library",
                    "Move to library…",
                    p,
                    !s.busy,
                    move |s, tx| s.copy_books_to_library(tx, vec![book_id], true),
                )
                .grow(1.),
            )
            .child(
                button("copy-metadata", "Copy metadata", p, !s.busy, |s, tx| {
                    s.copy_book_metadata(tx)
                })
                .grow(1.),
            ),
    );

    // Data files & containing folder
    panel = panel.child(
        row()
            .w_full()
            .gap(6.)
            .child(
                button("data-files", "Data files…", p, !s.busy, |s, _| {
                    s.open_attachments()
                })
                .grow(1.),
            )
            .child(
                button("open-folder", "Reveal folder", p, !s.busy, |s, tx| {
                    s.open_book_folder(tx)
                })
                .grow(1.),
            ),
    );
    let ann_count = book.extra.get("annotations").map_or(0, Vec::len);
    let ann_label = if ann_count > 0 {
        format!("Annotations ({ann_count})")
    } else {
        "Annotations".to_owned()
    };
    panel = panel.child(
        row().w_full().child(
            button("detail-annotations", &ann_label, p, !s.busy, move |s, _| {
                s.open_annotations(Some(book_id))
            })
            .grow(1.),
        ),
    );

    panel = panel.child(subtle_divider(p));
    panel = if s.confirming_removal {
        panel.child(
            col()
                .key("detail-confirm-remove")
                .w_full()
                .padding(12.)
                .gap(8.)
                .radius(10.)
                .fill(p.error_container)
                .border(1., p.error.alpha(0.35))
                .child(
                    text(format!(
                        "Move “{}” and its formats to the library trash?",
                        book.title
                    ))
                    .font(TextStyle::new(13., 560.))
                    .color(p.on_error_container)
                    .wrap(),
                )
                .child(
                    row()
                        .gap(6.)
                        .child(danger_button(
                            "confirm-remove",
                            "Remove",
                            p,
                            !s.busy,
                            true,
                            |s, _| s.remove_book(),
                        ))
                        .child(button("cancel-remove", "Keep book", p, !s.busy, |s, _| {
                            s.confirming_removal = false
                        })),
                ),
        )
    } else {
        panel.child(row().key("detail-remove-btn").child(danger_button(
            "remove",
            "Remove from library…",
            p,
            !s.busy,
            false,
            |s, _| s.confirming_removal = true,
        )))
    };
    theme::with_scroll_bar(outer_panel.child(panel), p)
}

fn ordered_output_formats(preferred: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = bindery_formats::OUTPUT_FORMATS
        .iter()
        .copied()
        .filter(|&ext| ext != "oeb")
        .collect();
    if let Some(pos) = out
        .iter()
        .position(|&ext| ext.eq_ignore_ascii_case(preferred))
    {
        let pref = out.remove(pos);
        out.insert(0, pref);
    }
    out
}
