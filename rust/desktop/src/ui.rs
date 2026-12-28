use crate::{
    BulkPanel, PAGE_SIZE, Sort, State,
    theme::{self, Palette},
};
use rune::{Cx, El, ScrollSpec, col, el, row, text, tok::TextStyle};
use rune_kit::{
    Callout, Checkbox, ControlSize, Divider, IconButton, IconButtonVariant, Keybind, Link,
    LinkVariant, ScrollBar, glyphs,
};

pub(crate) use crate::theme::{
    BadgeTone, badge, button, card, danger_button, elevated_card, field_label, filled_button,
    heading, headline, muted, section, segmented_control, segmented_tabs, text_field, title_sm,
    tonal_button,
};
use crate::theme::{display, status_banner, surface_card, top_bar};

fn mount_overlays(
    s: &State,
    cx: &Cx<State>,
    p: Palette,
    allow_cover_preview: bool,
    base: El,
    mut overlays: Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    if let Some(dlg) = &s.category_meta_dialog {
        mount_category_meta_dialog(s, dlg, p, kit, &mut overlays);
    }
    if allow_cover_preview
        && s.cover_lightbox
        && let (Some(cover), Some(book)) = (s.cover_full.as_ref().or(s.cover.as_ref()), s.book())
    {
        mount_cover_preview(s, cover, book, cx, p, kit, &mut overlays);
    }
    if let Some(req) = &s.popup_menu
        && req.is_open()
    {
        let _ = rune_kit::Menu::from_popup_menu(
            "in-window-popup-menu",
            req,
            |s: &mut State, picked, tx: &mut rune::Tx| {
                s.popup_menu = None;
                tx.resolve_popup_menu(picked);
            },
        )
        .build(kit, &mut overlays);
    }
    if s.shortcuts_open {
        mount_shortcuts_dialog(p, kit, &mut overlays);
    }
    rune_kit::root(base, overlays)
}

fn effective_chrome_insets(cx: &Cx<State>) -> rune::ChromeInsets {
    let mut insets = cx.chrome_insets();
    // On macOS, rune-host populates `titlebar_inset()` during window creation
    // before the first resize/fullscreen `sync_chrome_core()` populates `chrome_insets()`.
    if insets.leading == 0.0 && insets.trailing == 0.0 {
        let leading = cx.titlebar_inset();
        if leading > 0.0 {
            insets.leading = leading;
        }
    }
    insets
}

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = theme::palette_with_contrast(
        s.theme_override.unwrap_or_else(|| cx.system_dark()),
        cx.system_increased_contrast(),
    );
    cx.caption_color(p.on_surface);
    let insets = effective_chrome_insets(cx);
    let mut overlays = Vec::new();
    let in_library = !s.tools_visible && !s.devices.visible;
    let (base, allow_preview) = if let Some(pane) = &s.full_text {
        (crate::full_text::view(s, pane, insets, p), false)
    } else if let Some(pane) = &s.annotations {
        (crate::annotations::view(s, pane, insets, p), false)
    } else if let Some(batch) = &s.duplicate_review {
        (crate::duplicates::view(s, batch, insets, p), false)
    } else if in_library && let Some(editor) = &s.editor {
        (
            crate::metadata::view(s, editor, insets, p, &mut overlays),
            false,
        )
    } else {
        (
            window(s, p, cx.window_size(), insets, &mut overlays),
            in_library,
        )
    };
    mount_overlays(s, cx, p, allow_preview, base, overlays)
}

pub(crate) fn status_banner_footer(
    s: &State,
    key: &'static str,
    px: f32,
    p: Palette,
) -> Option<El> {
    (!s.message.is_empty()).then(|| {
        row().key(key).w_full().px(px).pb(12.).child(status_banner(
            &s.message,
            s.message_level,
            s.busy,
            p,
        ))
    })
}

fn window(
    s: &State,
    p: Palette,
    (width, height): (f32, f32),
    insets: rune::ChromeInsets,
    overlays: &mut Vec<El>,
) -> El {
    let mut root = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(p.surface)
        .key_layer(handle_library_key)
        .child(navigation_bar(s, p, width, insets))
        .child(workspace(s, p, width, height, overlays));

    if let Some(footer) = status_banner_footer(s, "window-status", 16., p) {
        root = root.child(footer);
    }
    root
}

fn navigation_bar(s: &State, p: Palette, width: f32, insets: rune::ChromeInsets) -> El {
    let ready = !s.busy;
    let kit = theme::kit_ref(p);
    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(brand(p).pr(4.).key("header-brand"))
        .child(navigation_tabs(s, p));

    // Keep the library identity and its actions together when the toolbar runs out of room.
    let usable_width = (width - insets.leading - insets.trailing).max(0.0);
    let second_row =
        usable_width < 1120. && s.library.is_some() && !s.tools_visible && !s.devices.visible;
    let bar = if second_row {
        bar.child(el().grow(1.))
    } else {
        library_controls(bar, s, p, usable_width < 900., false)
    };
    let (theme_label, theme_help) = match s.theme_override {
        None => ("Auto", "Using system appearance. Switch to light mode"),
        Some(false) => ("Light", "Switch to dark mode"),
        Some(true) => ("Dark", "Use system appearance"),
    };
    let bar = bar
        .child(
            rune_kit::Button::new(theme_label)
                .variant(rune_kit::ButtonVariant::Outline)
                .control_size(ControlSize::Large)
                .help(theme_help)
                .disabled(!ready)
                .on_press(|s: &mut State, tx: &mut rune::Tx| s.cycle_theme(tx))
                .build(kit)
                .w(64.)
                .key("toggle-theme"),
        )
        .child(
            IconButton::new(&glyphs::KEYBOARD)
                .variant(IconButtonVariant::Outline)
                .label("Keyboard shortcuts & gestures")
                .help("Keyboard shortcuts & gestures")
                .shortcut("mod+slash")
                .disabled(!ready)
                .on_press(|s: &mut State| s.shortcuts_open = !s.shortcuts_open)
                .build(kit)
                .key("toggle-shortcuts"),
        );
    let header = top_bar(bar, insets, p);
    if second_row {
        col()
            .key("navigation-stacked")
            .w_full()
            .child(header)
            .child(
                col()
                    .w_full()
                    .fill(p.surface_container_low)
                    .child(library_controls(
                        row().w_full().px(20.).py(8.).gap(8.).center_y(),
                        s,
                        p,
                        false,
                        true,
                    ))
                    .child(Divider::horizontal().build(kit)),
            )
    } else {
        header.key("navigation-inline")
    }
}

fn brand_icon() -> &'static rune::Pixels {
    static ICON: std::sync::OnceLock<rune::Pixels> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let img = image::load_from_memory(crate::APP_ICON_PNG)
            .expect("bundled app icon must be valid PNG")
            .resize_exact(128, 128, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        rune::Pixels::from_rgba(img.width(), img.height(), img.into_raw())
    })
}

fn brand(p: Palette) -> El {
    row()
        .center_y()
        .gap(8.)
        .child(
            el().w(28.)
                .h(28.)
                .pixels_fit(brand_icon(), rune::SurfaceFit::Fit),
        )
        .child(heading(crate::APP_NAME, 18., p))
}

fn navigation_tabs(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let nav_idx = if s.devices.visible {
        1
    } else if s.tools_visible {
        2
    } else {
        0
    };
    segmented_tabs(
        "primary-nav",
        "Primary navigation",
        &["Library", "Devices", "Library tools"],
        nav_idx,
        p,
        ready,
        |s, idx, _| match idx {
            0 => {
                s.close_tools();
                s.close_devices();
            }
            1 => {
                s.close_tools();
                s.show_devices();
            }
            _ => {
                s.open_tools();
            }
        },
    )
}

fn library_controls(mut bar: El, s: &State, p: Palette, compact: bool, stacked: bool) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    if let Some(lib) = &s.library {
        let name = lib.root.file_name().unwrap_or_default().to_string_lossy();
        if compact {
            return bar.child(el().grow(1.)).child(button(
                "open",
                "Switch library",
                p,
                ready,
                switch_library,
            ));
        }
        let count_label = theme::plural(lib.books.len(), "book", "books");
        let mut identity = row()
            .center_y()
            .gap(8.)
            .grow(1.)
            .min_w(0.)
            .child(
                text(name.into_owned())
                    .font(TextStyle::new(14., 620.))
                    .color(p.on_surface)
                    .min_w(0.)
                    .truncate(),
            )
            .child(badge(count_label, BadgeTone::Neutral, p))
            .child(button("open", "Switch", p, ready, switch_library));
        if !stacked {
            identity = identity.pl(4.);
        }
        bar = bar.child(identity.key("header-library-identity"));
        if !s.tools_visible && !s.devices.visible {
            bar = bar
                .child(filled_button(
                    "add",
                    "Add books…",
                    p,
                    ready,
                    |_, tx: &mut rune::Tx| State::choose_books(tx),
                ))
                .child(button("import-more", "Import…", p, ready, open_import_menu))
                .child(button("refresh", "Refresh", p, ready, |s, _| {
                    s.refresh_explicit()
                }));
            if !stacked {
                bar = bar.child(
                    Divider::vertical()
                        .build(kit)
                        .h(20.)
                        .key("header-actions-divider"),
                );
            }
        }
    } else {
        bar = bar.child(el().grow(1.));
    }
    bar
}

fn open_import_menu(_: &mut State, tx: &mut rune::Tx) {
    let menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("add-folder", "Add books from folder…"))
        .item(rune::PopupItem::new("add-empty", "Add empty book"));
    tx.popup_menu(
        menu,
        "import-more",
        |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            match picked {
                Some("add-folder") => State::choose_book_folder(tx),
                Some("add-empty") => s.add_empty_book(),
                _ => {}
            }
        },
    );
}

fn switch_library(s: &mut State, tx: &mut rune::Tx) {
    let recent = s.recent_libraries.clone();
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
        menu = menu.item(rune::PopupItem::new(format!("recent:{idx}"), name).checked(is_cur));
    }
    menu = menu
        .separator()
        .item(rune::PopupItem::new("browse", "Browse for library…"))
        .item(rune::PopupItem::new("create", "Create new library…"));
    tx.popup_menu(
        menu,
        "open",
        move |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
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
        },
    );
}

fn workspace(s: &State, p: Palette, width: f32, height: f32, overlays: &mut Vec<El>) -> El {
    let pane = |key: &'static str, child: El| {
        col()
            .key(key)
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(child)
    };
    if s.tools_visible {
        pane("pane-tools", crate::tools::view(s, p, overlays))
    } else if s.devices.visible {
        pane("pane-devices", crate::device::view(s, p, width, overlays))
    } else if let Some(lib) = &s.library {
        library_pane(s, lib, p, height, overlays)
    } else {
        welcome(s, p)
    }
}

fn library_pane(
    s: &State,
    lib: &crate::Library,
    p: Palette,
    height: f32,
    overlays: &mut Vec<El>,
) -> El {
    let kit = theme::kit_ref(p);
    let cat_el = catalogue(s, lib, p, height, overlays);
    let center_and_right = if s.details_visible {
        rune_kit::SplitPane::horizontal(s.details_split, cat_el, details(s, lib, p, overlays))
            .key("split-details")
            .min_sizes(280.0, 260.0)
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
            .min_sizes(180.0, 360.0)
            .label("Resize tag browser")
            .tab_stop(true)
            .on_change(|s: &mut State, r| s.tag_split = r)
            .on_double_press(|s: &mut State| s.tag_split = 0.21)
            .build(kit)
    } else {
        center_and_right
    };
    let mut pane = col()
        .key("pane-library")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .padding(16.)
        .gap(12.)
        .fill(p.surface)
        .on_drop_hover(|s: &mut State, over, _| s.drop_hover_library = over)
        .on_drop_files(|s: &mut State, files, _| {
            s.drop_hover_library = false;
            if !s.busy && !files.is_empty() {
                s.import(files.to_vec());
            }
        });
    if !s.selected_books.is_empty() {
        pane = pane.child(catalogue_bulk_bar(s, lib, p, height, overlays));
    }
    pane = pane.child(
        row()
            .key("library-body")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .child(split_body),
    );
    if s.drop_hover_library {
        pane = pane.border(2., p.primary);
    }
    pane
}

fn welcome(s: &State, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let mut card_body = elevated_card(p)
        .w(500.)
        .center()
        .padding(32.)
        .gap(16.)
        .child(
            el().w(52.)
                .h(52.)
                .pixels_fit(brand_icon(), rune::SurfaceFit::Fit),
        )
        .child(display("Welcome to Bindery", p))
        .child(
            muted(
                "Open a library folder or create a new one to organize and read your books.",
                p,
            )
            .w_full()
            .align(rune::Align::Center),
        )
        .child(
            row()
                .gap(8.)
                .pt(8.)
                .child(filled_button(
                    "open",
                    "Open library…",
                    p,
                    ready,
                    |_, tx| State::open(tx, false),
                ))
                .child(tonal_button(
                    "new",
                    "Create library…",
                    p,
                    ready,
                    |_, tx| State::open(tx, true),
                )),
        );
    if !s.recent_libraries.is_empty() {
        let mut recent = theme::inset_panel(p)
            .key("welcome-recent-libraries")
            .gap(4.)
            .child(section("Recent libraries", p));
        for (idx, path) in s.recent_libraries.iter().take(5).enumerate() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| path.display().to_string());
            let path_text = path.display().to_string();
            let target = path.clone();
            recent = recent.child(
                rune_kit::SidebarRow::new(name)
                    .subtitle(path_text.as_str())
                    .on_select(move |s: &mut State, _| {
                        if !s.busy {
                            s.open_library_path(target.clone(), false);
                        }
                    })
                    .build(kit)
                    .help(path_text)
                    .key(format!("welcome-recent-{idx}")),
            );
        }
        card_body = card_body.child(recent);
    }
    card_body = card_body.child(
        text("Compatible with existing Calibre libraries.")
            .key("welcome-calibre-note")
            .font(TextStyle::new(12., 430.))
            .color(p.on_surface_variant)
            .align(rune::Align::Center),
    );
    col()
        .key("pane-welcome")
        .grow(1.)
        .w_full()
        .min_h(0.)
        .padding(24.)
        .fill(p.surface)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .grow(1.)
                .shrink_by(0.)
                .center()
                .child(card_body),
        )
        .scroll_bar(kit)
}

pub(crate) fn is_plain_escape(k: &rune::KeyEvent) -> bool {
    matches!(k.key, rune::Key::Escape)
        && !k.mods.ctrl
        && !k.mods.alt
        && !k.mods.cmd
        && !k.mods.logo
        && !k.mods.shift
}

pub(crate) fn is_plain_cmd(k: &rune::KeyEvent, ch: char) -> bool {
    if k.mods.shift || k.mods.alt {
        return false;
    }
    match &k.key {
        rune::Key::Command(c) => c.eq_ignore_ascii_case(&ch),
        rune::Key::Text(s) if k.mods.cmd || k.mods.ctrl => {
            s.len() == 1
                && s.chars()
                    .next()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&ch))
        }
        _ => false,
    }
}

fn handle_library_key(s: &mut State, k: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    // Let Rune's modal stack (Dialog, Menu, Preview) own keys while an overlay is open,
    // preserving Preview's two-stage Escape (zoom-to-fit, then close) and Menu cleanup.
    if s.has_open_popup_menu()
        || s.shortcuts_open
        || s.category_meta_dialog.is_some()
        || (s.cover_lightbox && (s.cover_full.is_some() || s.cover.is_some()) && s.book().is_some())
        || (s.details_visible
            && s.conversion_visible
            && s.selected_format_convertible()
            && s.attachments.is_none()
            && s.convert_target_combo.is_open())
        || (s.bulk_panel == Some(BulkPanel::Convert)
            && !s.selected_books.is_empty()
            && s.any_selected_book_convertible()
            && s.bulk_convert_combo.is_open())
        || s.sort_select.is_open()
    {
        return false;
    }
    if s.busy
        || s.tools_visible
        || s.devices.visible
        || s.annotations.is_some()
        || s.editor.is_some()
        || s.full_text.is_some()
        || s.duplicate_review.is_some()
        || s.library.is_none()
    {
        return false;
    }
    if is_plain_cmd(k, 'f') {
        tx.focus("search", true);
        return true;
    }
    if is_plain_escape(k) {
        if s.details_visible
            && let Some(a) = s.attachments.as_mut()
            && a.confirm
        {
            a.confirm = false;
            return true;
        }
        let details_inline = s.details_visible
            && (s.confirming_removal
                || (s.conversion_visible && s.selected_format_convertible())
                || s.format_change.is_some()
                || s.attachments.is_some());
        let saved_searches_visible = s.saved_searches_open
            && s.library
                .as_ref()
                .is_some_and(|l| !l.saved_searches.is_empty());
        if details_inline || s.bulk_panel.is_some() || saved_searches_visible {
            if s.details_visible {
                s.confirming_removal = false;
                s.conversion_visible = false;
                s.convert_target_combo.close();
                s.format_change = None;
                s.attachments = None;
            }
            s.bulk_panel = None;
            s.bulk_convert_combo.close();
            s.saved_searches_open = false;
            return true;
        }
        return false;
    }
    if tx.text_focused() {
        return false;
    }
    if is_plain_cmd(k, 'a') {
        s.select_all_matching();
        return true;
    }
    if k.mods.ctrl || k.mods.alt || k.mods.cmd || k.mods.logo || k.mods.shift {
        return false;
    }
    match &k.key {
        rune::Key::Text(ch) if ch == "/" => {
            tx.focus("search", true);
            true
        }
        rune::Key::Up => {
            if tx.focus_within("tag-browser") || (!s.cover_grid && tx.focus_within("book-table")) {
                return false;
            }
            s.step_selection(-1);
            if !s.cover_grid
                && let Some(id) = s.selected
            {
                tx.scroll_into_view_in("book-table", format!("book-{id}"));
            }
            true
        }
        rune::Key::Down => {
            if tx.focus_within("tag-browser") || (!s.cover_grid && tx.focus_within("book-table")) {
                return false;
            }
            s.step_selection(1);
            if !s.cover_grid
                && let Some(id) = s.selected
            {
                tx.scroll_into_view_in("book-table", format!("book-{id}"));
            }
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
        rune::Key::Text(ch) if ch.eq_ignore_ascii_case("c") => s.open_conversion_panel(true),
        rune::Key::Text(ch) if ch.eq_ignore_ascii_case("o") => {
            if s.selected.is_some() {
                s.open_book_folder(tx);
                return true;
            }
            false
        }
        rune::Key::Text(ch) if ch.eq_ignore_ascii_case("m") => {
            if s.selected_books.len() >= 2 {
                s.toggle_bulk_panel(BulkPanel::Merge);
                return true;
            }
            false
        }
        rune::Key::Delete | rune::Key::Backspace => {
            if !s.selected_books.is_empty() {
                s.bulk_panel = Some(BulkPanel::Remove);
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
}

fn shortcut_keycaps(spec: &str) -> Vec<String> {
    spec.parse::<rune::Shortcut>()
        .map(|sc| sc.keycaps())
        .unwrap_or_else(|_| vec![spec.to_owned()])
}

fn mount_shortcuts_dialog(p: Palette, kit: &rune_kit::Kit, overlays: &mut Vec<El>) {
    enum ShortcutKeys<'a> {
        Spec(&'a str),
        Caps(&'a [&'a str]),
    }
    type ShortcutGroup<'a> = (&'a str, &'a [(ShortcutKeys<'a>, &'a str)]);
    let mod_cap = shortcut_keycaps("mod+a")
        .into_iter()
        .next()
        .unwrap_or_else(|| "Ctrl".to_owned());
    let shift_cap = shortcut_keycaps("shift+a")
        .into_iter()
        .next()
        .unwrap_or_else(|| "Shift".to_owned());
    let groups: &[ShortcutGroup<'_>] = &[
        (
            "Library",
            &[
                (ShortcutKeys::Spec("mod+o"), "Open library"),
                (ShortcutKeys::Spec("mod+shift+n"), "Create library"),
                (ShortcutKeys::Spec("mod+i"), "Add books to library"),
                (ShortcutKeys::Spec("mod+r"), "Refresh library"),
                (ShortcutKeys::Spec("mod+comma"), "Open preferences"),
                (ShortcutKeys::Spec("mod+slash"), "Toggle keyboard shortcuts"),
            ],
        ),
        (
            "Navigation and view",
            &[
                (ShortcutKeys::Caps(&["↑", "↓"]), "Move book selection"),
                (ShortcutKeys::Caps(&["/"]), "Focus library search"),
                (ShortcutKeys::Spec("mod+f"), "Focus library search"),
                (ShortcutKeys::Spec("mod+shift+f"), "Find in book text"),
                (ShortcutKeys::Spec("mod+shift+t"), "Toggle tag browser"),
                (ShortcutKeys::Spec("mod+shift+g"), "Toggle cover grid"),
                (ShortcutKeys::Spec("mod+shift+d"), "Toggle book details"),
                (
                    ShortcutKeys::Caps(&["Double-click"]),
                    "Open book in default reader app",
                ),
                (
                    ShortcutKeys::Caps(&["Right-click"]),
                    "Open book or category context menu",
                ),
                (
                    ShortcutKeys::Caps(&["Esc"]),
                    "Close open dialog, menu, or panel",
                ),
            ],
        ),
        (
            "Editing",
            &[
                (
                    ShortcutKeys::Caps(&["E"]),
                    "Edit metadata for the selected book or books",
                ),
                (ShortcutKeys::Caps(&["V"]), "Open selected book"),
                (
                    ShortcutKeys::Caps(&["C"]),
                    "Show or hide conversion options",
                ),
                (ShortcutKeys::Caps(&["O"]), "Show book folder on disk"),
                (ShortcutKeys::Caps(&["M"]), "Merge selected books (2+)"),
                (ShortcutKeys::Caps(&["Delete"]), "Remove selected books"),
                (ShortcutKeys::Spec("mod+a"), "Select all matching books"),
                (
                    ShortcutKeys::Caps(&["__SHIFT__", "Click"]),
                    "Select range of books",
                ),
                (
                    ShortcutKeys::Caps(&["__MOD__", "Click"]),
                    "Toggle book selection",
                ),
                (ShortcutKeys::Spec("mod+s"), "Save metadata changes"),
            ],
        ),
    ];
    let mut rows = col().w_full().gap(8.).shrink_by(0.);
    for (gi, (group_title, entries)) in groups.iter().enumerate() {
        if gi > 0 {
            rows = rows.child(Divider::horizontal().build(kit).opacity(0.45));
        }
        rows = rows.child(section(group_title, p));
        for (keys, desc) in *entries {
            let caps_owned: Vec<String> = match keys {
                ShortcutKeys::Spec(spec) => shortcut_keycaps(spec),
                ShortcutKeys::Caps(list) => list
                    .iter()
                    .map(|&c| match c {
                        "__MOD__" => mod_cap.clone(),
                        "__SHIFT__" => shift_cap.clone(),
                        other => other.to_owned(),
                    })
                    .collect(),
            };
            let cap_refs: Vec<&str> = caps_owned.iter().map(String::as_str).collect();
            rows = rows.child(
                row()
                    .w_full()
                    .center_y()
                    .gap(12.)
                    .child(row().w(156.).child(Keybind::new(&cap_refs).build(kit)))
                    .child(muted(*desc, p).grow(1.)),
            );
        }
    }
    rune_kit::Dialog::new("shortcuts", "Keyboard shortcuts & gestures")
        .description("Drag books out of Bindery to export files, or drop ebooks and covers directly onto the window.")
        .open(true)
        .width(560.)
        .fit()
        .on_close(|s: &mut State| s.shortcuts_open = false)
        .body_scrollable(true)
        .body_padded(true)
        .child(rows.key("shortcuts-overlay"))
        .footer(button("close-shortcuts", "Close", p, true, |s, _| s.shortcuts_open = false))
        .build(kit, overlays);
}

fn mount_category_meta_dialog(
    s: &State,
    dlg: &crate::CategoryMetaDialog,
    p: Palette,
    kit: &rune_kit::Kit,
    overlays: &mut Vec<El>,
) {
    let ready = !s.busy && dlg.loaded;
    let is_link = dlg.kind == crate::CategoryMetaKind::Link;
    let title = if is_link {
        format!("Manage link — {}", dlg.value)
    } else {
        format!("Note — {}", dlg.value)
    };
    let description = format!("Category: {}", dlg.field_label);
    let mut body = col().key("category-meta-body").w_full().gap(12.);
    if let Some(err) = &dlg.error {
        body = body.child(
            Callout::danger()
                .description(err.clone())
                .description_color(p.on_error_container)
                .wrap_anywhere()
                .build(kit)
                .key("cat-meta-error")
                .min_w(0.),
        );
    }
    if is_link {
        let input = text_field(
            &dlg.input,
            "cat-meta-input",
            "Category link URL",
            "https://example.com/…",
            p,
            ready,
            |s: &mut State| {
                s.category_meta_dialog
                    .as_mut()
                    .map_or(&mut s.scratch_edit, |d| &mut d.input)
            },
        );
        body = body.child(
            rune_kit::Field::new()
                .label("URL")
                .control(input)
                .build(kit)
                .key("cat-meta-field"),
        );
        let url_trimmed = dlg.input.text.trim();
        let lower = url_trimmed.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            let open_url = url_trimmed.to_owned();
            body = body.child(row().key("cat-link-open-row").child(button(
                "cat-link-open",
                "Open link in browser",
                p,
                ready,
                move |s, tx| match crate::actions::open_external_url(&open_url, tx) {
                    Ok(()) => {
                        if let Some(dlg) = s.category_meta_dialog.as_mut() {
                            dlg.error = None;
                        }
                        s.clear_message();
                    }
                    Err(e) => {
                        if let Some(dlg) = s.category_meta_dialog.as_mut() {
                            dlg.error = Some(e.clone());
                        }
                        s.set_error(e);
                    }
                },
            )));
        }
    } else {
        let input = theme::prose_field(
            &dlg.input,
            "cat-meta-input",
            "Category note",
            p,
            ready,
            |s: &mut State| {
                s.category_meta_dialog
                    .as_mut()
                    .map_or(&mut s.scratch_edit, |d| &mut d.input)
            },
        );
        body = body.child(
            rune_kit::Field::new()
                .label("Note (plain text or HTML)")
                .control(input)
                .build(kit)
                .key("cat-meta-field"),
        );
    }

    let mut footer = row()
        .key("category-meta-footer")
        .w_full()
        .gap(8.)
        .flex_wrap()
        .justify_end()
        .child(button("cat-meta-cancel", "Cancel", p, !s.busy, |s, _| {
            s.category_meta_dialog = None;
        }));
    if !dlg.original.is_empty() {
        footer = footer.child(danger_button(
            "cat-meta-clear",
            if is_link { "Clear link" } else { "Delete note" },
            p,
            ready,
            false,
            |s, _| s.save_category_meta_dialog(true),
        ));
    }
    footer = footer.child(filled_button(
        "cat-meta-save",
        if is_link { "Save link" } else { "Save note" },
        p,
        ready,
        |s, _| s.save_category_meta_dialog(false),
    ));

    rune_kit::Dialog::new("category-meta", title)
        .description(description)
        .open(true)
        .width(if is_link { 480. } else { 540. })
        .fit()
        .close_disabled(s.busy)
        .on_close(|s: &mut State| s.category_meta_dialog = None)
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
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
    let authors = theme::display_authors(&book.authors);
    overlays.push(
        rune_kit::scrim("cover-lightbox-scrim", |s: &mut State| {
            s.close_cover_lightbox()
        })
        .fill(kit.c.scrim),
    );
    let caption = row()
        .center_y()
        .h(theme::ACTION_HEIGHT)
        .max_w(((win_w - 220.) * 0.5).max(160.))
        .min_w(0.)
        .shrink()
        .gap(8.)
        .px(12.)
        .radius(10.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .child(
            text(&book.title)
                .font(TextStyle::new(12.5, 560.))
                .color(p.on_surface)
                .min_w(0.)
                .shrink()
                .truncate(),
        )
        .child(muted(&authors, p).min_w(0.).shrink().truncate());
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
        .on_close(|s: &mut State, _| s.close_cover_lightbox())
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

pub(crate) fn format_file_size(bytes: u64) -> String {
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

fn tag_browser(s: &State, lib: &crate::Library, p: Palette) -> El {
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
        ("pages", "Pages"),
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
        if s.busy {
            return;
        }
        if let Some(key) = picked {
            s.toggle_list_column(key);
        }
    });
}

pub(crate) fn strip_html_description(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut tag = String::new();
    let mut chars = raw.chars().peekable();
    let starts_tag = |next: Option<&char>| {
        next.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
    };
    while let Some(ch) = chars.next() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                if t.starts_with("br") || t == "/p" || t == "/div" || t == "/li" {
                    out.push('\n');
                }
            } else if ch == '<' {
                out.push('<');
                out.push_str(&tag);
                tag.clear();
                if !starts_tag(chars.peek()) {
                    out.push('<');
                    in_tag = false;
                }
            } else {
                tag.push(ch);
            }
        } else if ch == '<' && starts_tag(chars.peek()) {
            in_tag = true;
            tag.clear();
        } else {
            out.push(ch);
        }
    }
    if in_tag {
        out.push('<');
        out.push_str(&tag);
    }
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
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
        "pages" => crate::catalogue::book_pages(book)
            .map(|n| n.to_string())
            .unwrap_or_default(),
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
    let has_convertible_formats = s.first_convertible_format_index().is_some();
    let connected = s.devices.is_connected();
    let mut menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("view", "Open in default app").enabled(has_formats))
        .item(rune::PopupItem::new("edit", "Edit metadata"))
        .separator()
        .item(rune::PopupItem::new("convert", "Convert & add…").enabled(has_convertible_formats))
        .item(rune::PopupItem::new("embed", "Update metadata inside files").enabled(has_formats))
        .item(rune::PopupItem::new("recount-pages", "Recount pages").enabled(has_formats))
        .item(rune::PopupItem::new("save", "Export book…").enabled(has_formats))
        .item(rune::PopupItem::new("copy", "Copy to another library…"))
        .item(rune::PopupItem::new("move", "Move to another library…"))
        .item(rune::PopupItem::new("folder", "Show in folder"))
        .item(rune::PopupItem::new("copy-meta", "Copy details"));
    if connected {
        menu = menu.item(
            rune::PopupItem::new("send-device", "Send to connected reader").enabled(has_formats),
        );
    }
    menu = menu
        .separator()
        .item(rune::PopupItem::new("remove", "Remove from library…"));
    tx.popup_menu(
        menu,
        press,
        move |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            let Some(action) = picked else { return };
            match action {
                "view" => s.view_book(tx),
                "edit" => s.edit(),
                "convert" => {
                    s.open_conversion_panel(false);
                }
                "embed" => s.embed_metadata_for(vec![id]),
                "recount-pages" => s.recount_pages_for(vec![id]),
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
        },
    );
}

fn book_grid_card(s: &State, i: usize, p: Palette) -> El {
    let Some(lib) = &s.library else {
        return el().size(140., 256.);
    };
    let Some(&idx) = s.page_items().get(i) else {
        return el().size(140., 256.);
    };
    let kit = theme::kit_ref(p);
    let book = &lib.books[idx];
    let id = book.id;
    let chosen = s.selected == Some(id);
    let checked = s.selected_books.contains(&id);
    let on_dev = s.on_device_book_ids.contains(&id);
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
            .padding(12.)
            .fill(p.surface_container_high)
            .center()
            .clip_rounded(8.)
            .child(
                text(&book.title)
                    .font(TextStyle::new(11.5, 620.))
                    .color(p.on_surface_variant)
                    .wrap()
                    .min_w(0.)
                    .wrap_anywhere()
                    .align(rune::Align::Center),
            )
    };
    let author_line = theme::display_authors(&book.authors);
    let mut content = col()
        .w_full()
        .h_full()
        .justify_start()
        .gap(4.)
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
            text(&author_line)
                .font(TextStyle::new(11., 440.))
                .color(if chosen {
                    p.on_primary_container.alpha(0.8)
                } else {
                    p.on_surface_variant
                })
                .truncate(),
        );
    if on_dev {
        content = content.child(badge("On device", BadgeTone::Success, p));
    }
    rune_kit::ListRow::new(&book.title)
        .key(format!("book-{id}"))
        .selected(chosen || checked)
        .title_with(move |_, _| content)
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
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
        .build(kit)
        .role("button")
        .description(if on_dev {
            format!("{author_line}, On device")
        } else {
            author_line
        })
        .items_start()
        .w(140.)
        .h(256.)
        .padding(12.)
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
        .on_double_press(move |s: &mut State, tx: &mut rune::Tx| {
            if !s.busy {
                s.select(Some(id));
                s.view_book(tx);
            }
        })
        .on_secondary_press(move |s: &mut State, press, tx: &mut rune::Tx| {
            open_book_context_menu(id, s, press, tx);
        })
        .drag_out(move |s: &State| s.drag_item_for_book(id))
}

fn catalogue_grid(s: &State, page_items: &[usize], p: Palette) -> El {
    let kit = theme::kit_ref(p);
    col()
        .key(format!("books-{}-grid", s.page))
        .w_full()
        .grow(1.)
        .min_h(80.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key("books-grid-virtual")
                .w_full()
                .padding(16.)
                .gap(12.)
                .virtual_grid(
                    page_items.len(),
                    (140., 256.),
                    |s: &State, i: usize| {
                        if let Some(lib) = &s.library
                            && let Some(&idx) = s.page_items().get(i)
                        {
                            std::borrow::Cow::Owned(format!("book-{}", lib.books[idx].id))
                        } else {
                            std::borrow::Cow::Owned(format!("book-grid-row-{i}"))
                        }
                    },
                    move |s: &State, i: usize| book_grid_card(s, i, p),
                ),
        )
        .scroll_bar(kit)
}

fn row_book_id(row: &str) -> Option<i64> {
    row.strip_prefix("book-")?.parse().ok()
}

fn book_cell(s: &State, i: usize, col_id: &str, p: Palette) -> rune_kit::Cell {
    let kit = theme::kit_ref(p);
    let Some(lib) = &s.library else {
        return rune_kit::Cell::text("");
    };
    let Some(&idx) = s.page_items().get(i) else {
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
        "select" => rune_kit::Cell::el(
            Checkbox::new(s.selected_books.contains(&id))
                .label(format!("Select {}", book.title))
                .hide_label()
                .disabled(s.busy)
                .on_toggle_tx(move |s: &mut State, tx: &mut rune::Tx| {
                    if tx.mods().shift {
                        s.select_range_checked(id);
                    } else {
                        s.toggle_book_checked(id);
                    }
                })
                .build(kit)
                .key(format!("select-book-{id}")),
        ),
        "title" => {
            let author_line = theme::display_authors(&book.authors);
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
            let on_dev = s.on_device_book_ids.contains(&id);
            if s.devices.sync_marks.contains(&id) || on_dev {
                let mut badges = row().pt(1.).gap(4.);
                if on_dev {
                    badges = badges.child(badge("On device", BadgeTone::Success, p));
                }
                if s.devices.sync_marks.contains(&id) {
                    badges = badges.child(
                        badge("Synced", BadgeTone::Tertiary, p)
                            .help("Reading progress synced from device"),
                    );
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
            } else if matches!(other, "size" | "pages") {
                rune_kit::Cell::text(val).mono().color(sub_color)
            } else {
                rune_kit::Cell::text(val).color(sub_color)
            }
        }
    }
}

fn catalogue_table(s: &State, lib: &crate::Library, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let (series_w, rating_w, format_w) = if s.tag_browser_open {
        (112., 92., 88.)
    } else {
        (152., 92., 96.)
    };
    let extra_cols: Vec<(String, String, f32)> = [
        ("pubdate", "Published", 92.),
        ("date", "Added", 92.),
        ("publisher", "Publisher", 116.),
        ("tags", "Tags", 128.),
        ("pages", "Pages", 72.),
        ("size", "Size", 76.),
    ]
    .into_iter()
    .map(|(k, l, w)| (k.to_owned(), l.to_owned(), w))
    .chain(
        lib.custom_columns
            .iter()
            .map(|c| (c.key.clone(), c.name.clone(), 104.)),
    )
    .collect();

    let mut table = rune_kit::Table::new(
        |s: &State| &s.book_table,
        |s: &mut State| &mut s.book_table,
        |s: &State| s.page_items().len(),
        |s: &State, i: usize| {
            if let Some(lib) = &s.library
                && let Some(&idx) = s.page_items().get(i)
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
    .fit_on_double_click(true)
    .keyboard_resize(true)
    .style(rune_kit::TableStyle {
        row_height: 60.0,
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
        rune_kit::TableColumn::new("title", "Title & author")
            .flex(2.4)
            .min(200.)
            .sortable(),
    )
    .column(
        rune_kit::TableColumn::new("series", "Series")
            .width(series_w)
            .min(84.)
            .sortable(),
    )
    .column(
        rune_kit::TableColumn::new("rating", "Rating")
            .width(rating_w)
            .min(88.)
            .sortable(),
    );
    for (col_key, col_label, col_w) in &extra_cols {
        let mut col_def = rune_kit::TableColumn::new(col_key.clone(), col_label.clone())
            .width(*col_w)
            .min(64.);
        if matches!(col_key.as_str(), "date" | "pages") {
            col_def = col_def.sortable();
        }
        if matches!(col_key.as_str(), "size" | "pages") {
            col_def = col_def.align(rune::Align::End);
        }
        table = table.column(col_def);
    }
    table = table.column(
        rune_kit::TableColumn::new("format", "Format")
            .width(format_w)
            .min(84.)
            .align(rune::Align::End)
            .sortable(),
    );
    table
        .cell(move |s: &State, i: usize, col_id: &str| book_cell(s, i, col_id, p))
        .row(|s: &State, i: usize, r: El| {
            let Some(lib) = &s.library else { return r };
            let Some(&idx) = s.page_items().get(i) else {
                return r;
            };
            let id = lib.books[idx].id;
            r.on_secondary_press(move |s: &mut State, press, tx: &mut rune::Tx| {
                open_book_context_menu(id, s, press, tx);
            })
            .drag_out(move |s: &State| s.drag_item_for_book(id))
        })
        .on_sort(|s: &mut State, col_id: &str, dir: rune_kit::SortDir, _| {
            if s.busy {
                s.sync_table_sort();
                return;
            }
            if let Some(column) = Sort::ALL.into_iter().find(|c| c.names().0 == col_id) {
                let desc = (column != s.order && column.descending_by_default())
                    || dir == rune_kit::SortDir::Descending;
                s.set_sort(column, desc);
            } else {
                s.sync_table_sort();
            }
        })
        .on_select(|s: &mut State, row_id: &str, tx: &mut rune::Tx| {
            if s.busy {
                s.sync_table_selection();
                return;
            }
            if let Some(id) = row_book_id(row_id) {
                let mods = tx.mods();
                if mods.shift {
                    s.select_range_checked(id);
                    s.sync_table_selection();
                } else if mods.cmd || mods.ctrl {
                    s.toggle_book_checked(id);
                    s.sync_table_selection();
                } else {
                    s.select(Some(id));
                }
            } else {
                s.sync_table_selection();
            }
        })
        .on_open(|s: &mut State, row_id: &str, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            if let Some(id) = row_book_id(row_id) {
                s.select(Some(id));
                s.view_book(tx);
            }
        })
        .on_header_secondary_press(|s: &mut State, _col_id: &str, press, tx: &mut rune::Tx| {
            if !s.busy {
                open_columns_menu(s, press, tx);
            }
        })
        .build(s, kit)
        .grow(1.)
        .min_h(80.)
}

fn catalogue_search(s: &State, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    theme::search_input_control(
        &s.query,
        "Filter books",
        "Search title, author, tag, series, or format…",
        p,
        !s.busy,
        |s: &mut State| &mut s.query,
        |s: &mut State, _| {
            s.query.replace_text("");
            s.filter();
        },
    )
    .on_change(|s: &mut State, _| s.filter())
    .build(kit)
    .key("search")
    .grow(1.)
    .min_w(200.)
}

fn catalogue_sort(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let options = Sort::ALL.map(|c| rune_kit::SelectOption::new(c.names().0, c.label()));
    theme::field_select(
        theme::FieldSelectSpec {
            key: "sort-library".into(),
            label: "Sort books by".into(),
            current: Some(s.order.names().0),
            width: Some(132.),
            disabled: s.busy,
            p,
        },
        options,
        s.sort_select,
        |s: &mut State| &mut s.sort_select,
        |s: &mut State, picked: &str, _| {
            if let Some(column) = Sort::ALL.into_iter().find(|c| c.names().0 == picked) {
                s.set_sort(column, column.descending_by_default());
            }
        },
        overlays,
    )
}

fn sort_direction(s: &State, p: Palette) -> El {
    let (glyph, label) = if s.sort_desc {
        (&glyphs::CHEVRON_DOWN, "Sort descending")
    } else {
        (&glyphs::CHEVRON_UP, "Sort ascending")
    };
    IconButton::new(glyph)
        .variant(IconButtonVariant::Outline)
        .label(label)
        .help("Toggle sort direction")
        .disabled(s.busy)
        .on_press(|s: &mut State| s.set_sort(s.order, !s.sort_desc))
        .build(theme::kit_ref(p))
        .key("sort-direction")
}

fn catalogue_filter_bar(s: &State, lib: &crate::Library, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let tb_label = if s.tag_filters.is_empty() {
        "Tag browser".to_string()
    } else {
        format!("Tag browser ({})", s.tag_filters.len())
    };
    let control = |label: &str| {
        rune_kit::Button::new(label)
            .control_size(ControlSize::Large)
            .disabled(s.busy)
            .variant(rune_kit::ButtonVariant::Outline)
    };
    let toggle = |key: &'static str, label: &str, active: bool, action: fn(&mut State)| {
        let btn = control(label).pressed(active).on_press(action);
        if active {
            theme::tonal_skin(btn, p).build(kit)
        } else {
            btn.build(kit)
        }
        .key(key)
    };
    let mut filter_bar = row()
        .key("catalogue-filter-bar")
        .w_full()
        .center_y()
        .flex_wrap()
        .px(16.)
        .py(12.)
        .gap(8.)
        .fill(p.surface_container_low)
        .child(toggle(
            "toggle-tag-browser",
            &tb_label,
            s.tag_browser_open || !s.tag_filters.is_empty(),
            |s: &mut State| s.tag_browser_open = !s.tag_browser_open,
        ))
        .child(catalogue_search(s, p));
    if !s.query.text.is_empty() {
        filter_bar = filter_bar.child(
            control("Save search…")
                .on_press(|s: &mut State| {
                    let q = s.query.text.clone();
                    s.open_tools();
                    s.tools.open_saved_searches_tab(&q);
                })
                .build(kit)
                .key("quick-save-search"),
        );
    }
    if !lib.saved_searches.is_empty() {
        filter_bar = filter_bar.child(toggle(
            "toggle-saved-searches",
            "Saved searches",
            s.saved_searches_open,
            |s: &mut State| s.saved_searches_open = !s.saved_searches_open,
        ));
    }
    if s.devices.is_connected() {
        filter_bar = filter_bar.child(toggle(
            "filter-on-device",
            "On device",
            s.on_device_only,
            |s: &mut State| {
                s.on_device_only = !s.on_device_only;
                s.filter();
            },
        ));
    }
    let research_group = row()
        .key("catalogue-research-group")
        .center_y()
        .gap(8.)
        .child(
            control("Find in book text")
                .on_press(|s: &mut State| {
                    s.full_text = Some(Default::default());
                    s.clear_message();
                })
                .build(kit)
                .key("find-book-text"),
        )
        .child(
            control("Annotations")
                .on_press(|s: &mut State| s.open_annotations(None))
                .build(kit)
                .key("open-annotations"),
        );
    let mut view_group = row()
        .key("catalogue-view-group")
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(catalogue_sort(s, p, overlays))
        .child(sort_direction(s, p))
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
        view_group = view_group.child(
            control("Columns")
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    open_columns_menu(s, "choose-columns", tx)
                })
                .build(kit)
                .key("choose-columns"),
        );
    }
    view_group = view_group.child(toggle(
        "toggle-details-pane",
        "Details",
        s.details_visible,
        |s: &mut State| s.toggle_details_pane(),
    ));
    filter_bar.child(research_group).child(view_group)
}

fn catalogue_bulk_bar(
    s: &State,
    lib: &crate::Library,
    p: Palette,
    height: f32,
    overlays: &mut Vec<El>,
) -> El {
    let mut bulk_bar = col()
        .key("bulk-actions-bar")
        .w_full()
        .px(16.)
        .py(8.)
        .gap(8.)
        .radius(14.)
        .fill(p.secondary_container.alpha(0.55))
        .border(1., p.outline_variant);
    let active_panel = match s.bulk_panel {
        Some(BulkPanel::Merge) => s.selected_books.len() >= 2,
        Some(BulkPanel::Convert) => s.any_selected_book_convertible(),
        Some(BulkPanel::Remove) => true,
        None => false,
    };
    if height >= 680. || !active_panel {
        bulk_bar = bulk_bar.child(bulk_actions(s, p).key("bulk-actions-row"));
    }
    match s.bulk_panel {
        Some(BulkPanel::Merge) if s.selected_books.len() >= 2 => {
            bulk_bar.child(merge_confirmation(s, lib, p))
        }
        Some(BulkPanel::Convert) if s.any_selected_book_convertible() => {
            bulk_bar.child(bulk_conversion(s, p, overlays))
        }
        Some(BulkPanel::Remove) => bulk_bar.child(removal_confirmation(s, p)),
        Some(BulkPanel::Merge | BulkPanel::Convert) | None => bulk_bar,
    }
}

fn open_bulk_more_menu(s: &mut State, tx: &mut rune::Tx) {
    if s.busy {
        return;
    }
    let can_merge = s.selected_books.len() >= 2;
    let has_formats = s.any_selected_book_has_formats();
    let connected = s.devices.is_connected();
    let mut menu = rune::PopupMenu::new();
    if can_merge {
        menu = menu.item(rune::PopupItem::new("merge", "Merge…"));
    }
    menu = menu
        .item(rune::PopupItem::new("embed", "Update metadata inside files").enabled(has_formats))
        .item(rune::PopupItem::new("recount-pages", "Recount pages").enabled(has_formats))
        .item(rune::PopupItem::new("copy", "Copy to another library…"))
        .item(rune::PopupItem::new("move", "Move to another library…"))
        .item(rune::PopupItem::new("save", "Export books…").enabled(has_formats));
    if !connected {
        menu = menu
            .separator()
            .item(rune::PopupItem::new("send-device", "Send to reader…").enabled(has_formats));
    }
    tx.popup_menu(
        menu,
        "bulk-more-actions",
        |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            match picked {
                Some("merge") => s.toggle_bulk_panel(BulkPanel::Merge),
                Some("embed") => s.embed_metadata_for(s.selected_book_ids()),
                Some("recount-pages") => s.recount_pages_for(s.selected_book_ids()),
                Some("copy") => s.copy_books_to_library(tx, s.selected_book_ids(), false),
                Some("move") => s.copy_books_to_library(tx, s.selected_book_ids(), true),
                Some("save") => s.bulk_save_to_disk(tx),
                Some("send-device") => open_devices_for_bulk_selection(s),
                _ => {}
            }
        },
    );
}

fn open_devices_for_bulk_selection(s: &mut State) {
    s.close_tools();
    if s.selected_books.len() == 1
        && let Some(&id) = s.selected_books.iter().next()
        && s.selected != Some(id)
    {
        s.select(Some(id));
    }
    s.show_devices();
}

fn bulk_actions(s: &State, p: Palette) -> El {
    let n = s.selected_books.len();
    let mut actions_row = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(badge(format!("{n} selected"), BadgeTone::Accent, p))
        .child(tonal_button(
            "bulk-edit-selected",
            "Edit metadata…",
            p,
            !s.busy,
            |s, _| s.open_bulk_editor(),
        ))
        .child(button(
            "bulk-convert-toggle",
            "Convert…",
            p,
            !s.busy && s.any_selected_book_convertible(),
            |s, _| s.toggle_bulk_panel(BulkPanel::Convert),
        ));
    if s.devices.is_connected() {
        actions_row = actions_row.child(button(
            "bulk-send-device",
            "Send to reader…",
            p,
            !s.busy && s.any_selected_book_has_formats(),
            |s, _| open_devices_for_bulk_selection(s),
        ));
    }
    let left_actions = actions_row
        .child(button(
            "bulk-more-actions",
            "More…",
            p,
            !s.busy,
            open_bulk_more_menu,
        ))
        .child(danger_button(
            "bulk-remove-selected",
            "Remove…",
            p,
            !s.busy,
            false,
            |s, _| s.toggle_bulk_panel(BulkPanel::Remove),
        ));
    row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .justify_between()
        .child(left_actions)
        .child(button(
            "bulk-clear-selection",
            "Clear selection",
            p,
            !s.busy,
            |s, _| s.clear_selection(),
        ))
}

fn merge_confirmation(s: &State, lib: &crate::Library, p: Palette) -> El {
    let n = s.selected_books.len();
    let target_title = s
        .merge_target_id()
        .and_then(|tid| lib.books.iter().find(|b| b.id == tid))
        .map(|b| b.title.as_str())
        .unwrap_or("target book");
    Callout::info()
        .description(format!(
            "Merge {} into “{target_title}”?",
            theme::plural(n, "selected book", "selected books")
        ))
        .description_color(p.on_primary_container)
        .wrap_anywhere()
        .action(button("bulk-merge-cancel", "Cancel", p, !s.busy, |s, _| {
            s.bulk_panel = None
        }))
        .action(button(
            "bulk-merge-keep",
            "Merge — keep others",
            p,
            !s.busy,
            |s, _| s.merge_selected_books(bindery_catalogue::bulk::MergeMode::KeepOthers),
        ))
        .action(tonal_button(
            "bulk-merge-only-formats",
            "Merge only formats — delete others",
            p,
            !s.busy,
            |s, _| {
                s.merge_selected_books(bindery_catalogue::bulk::MergeMode::OnlyFormatsDeleteOthers)
            },
        ))
        .action(filled_button(
            "bulk-merge-delete",
            "Merge — delete others",
            p,
            !s.busy,
            |s, _| s.merge_selected_books(bindery_catalogue::bulk::MergeMode::DeleteOthers),
        ))
        .build(theme::kit_ref(p))
        .key("bulk-confirm-merge")
}

fn bulk_conversion(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let options: Vec<rune_kit::ComboboxOption> =
        ordered_output_formats(&s.tools.prefs.output_format)
            .into_iter()
            .map(|ext| rune_kit::ComboboxOption::new(ext, ext.to_uppercase()))
            .collect();
    let combo = theme::field_combobox(
        theme::FieldComboboxSpec {
            key: "bulk-convert-target",
            label: "Bulk conversion target format",
            current_id: None,
            current_label: None,
            placeholder: "Choose target format…",
            search_placeholder: format!("Search {} formats…", options.len()),
            width: Some(220.),
            disabled: s.busy,
            p,
        },
        &options,
        &s.bulk_convert_combo,
        |s: &mut State| &mut s.bulk_convert_combo,
        |s: &mut State, picked: &str, _| {
            if let Some(&ext) = bindery_formats::OUTPUT_FORMATS
                .iter()
                .find(|&&f| f.eq_ignore_ascii_case(picked))
            {
                s.bulk_convert_and_add(ext);
            }
        },
        overlays,
    );
    row()
        .key("bulk-convert-bar")
        .w_full()
        .gap(8.)
        .center_y()
        .child(muted("Convert and add", p))
        .child(combo)
        .child(button(
            "bulk-convert-cancel",
            "Cancel",
            p,
            !s.busy,
            |s, _| {
                s.bulk_panel = None;
                s.bulk_convert_combo.close();
            },
        ))
}

fn removal_confirmation(s: &State, p: Palette) -> El {
    let n = s.selected_books.len();
    Callout::danger()
        .title(format!("Remove {}?", theme::plural(n, "book", "books")))
        .description(format!(
            "Move {} to library trash?",
            theme::plural(n, "selected book", "selected books")
        ))
        .description_color(p.on_error_container)
        .wrap_anywhere()
        .action(button(
            "bulk-confirm-remove-no",
            "Cancel",
            p,
            !s.busy,
            |s, _| {
                s.bulk_panel = None;
                s.bulk_convert_combo.close();
            },
        ))
        .action(danger_button(
            "bulk-confirm-remove-yes",
            "Move to trash",
            p,
            !s.busy,
            true,
            |s, _| s.bulk_remove_selected(),
        ))
        .build(theme::kit_ref(p))
        .key("bulk-confirm-remove")
}

fn empty_catalogue(s: &State, empty_library: bool, p: Palette) -> El {
    let (title, help, action) = if empty_library {
        (
            "Your library is empty",
            "Add books or drop ebook files here to start your library.",
            filled_button(
                "empty-add-books",
                "Add books…",
                p,
                !s.busy,
                |_, tx: &mut rune::Tx| State::choose_books(tx),
            ),
        )
    } else {
        (
            "No matching books",
            "Try a different search or clear your active filters.",
            tonal_button(
                "empty-clear-filters",
                "Clear filters",
                p,
                !s.busy,
                |s, _| {
                    s.query.replace_text("");
                    s.tag_filters.clear();
                    s.active_virtual_library = None;
                    s.on_device_only = false;
                    s.filter();
                },
            ),
        )
    };
    col()
        .key(format!("books-{}", s.page))
        .w_full()
        .grow(1.)
        .min_h(0.)
        .center()
        .padding(32.)
        .gap(8.)
        .child(title_sm(title, p))
        .child(muted(help, p).align(rune::Align::Center))
        .child(row().pt(4.).child(action))
}

fn catalogue_footer(s: &State, lib: &crate::Library, p: Palette) -> El {
    let from = if s.matches.is_empty() {
        0
    } else {
        s.page * PAGE_SIZE + 1
    };
    let to = ((s.page + 1) * PAGE_SIZE).min(s.matches.len());

    let count_summary = if s.matches.is_empty() {
        "No books".to_owned()
    } else if from == 1 && to == s.matches.len() {
        theme::plural(to, "book", "books")
    } else if from == to {
        format!(
            "Showing {from} of {}",
            theme::plural(s.matches.len(), "book", "books")
        )
    } else {
        format!(
            "Showing {from}–{to} of {}",
            theme::plural(s.matches.len(), "book", "books")
        )
    };

    let footer = row()
        .key("catalogue-footer")
        .w_full()
        .center_y()
        .px(16.)
        .py(8.)
        .gap(8.)
        .flex_wrap()
        .fill(p.surface_container_low)
        .child(muted(count_summary, p).grow(1.))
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
        });
    if s.matches.len() <= PAGE_SIZE {
        return footer;
    }
    footer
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
        ))
}

fn saved_searches(s: &State, lib: &crate::Library, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let mut ss_row = row()
        .key("saved-searches-bar")
        .w_full()
        .center_y()
        .px(16.)
        .py(8.)
        .gap(8.)
        .flex_wrap()
        .fill(p.surface_container_low)
        .child(muted("Saved searches:", p));
    for (idx, (name, expr)) in lib.saved_searches.iter().enumerate() {
        let apply = expr.clone();
        let active = s.query.text.trim() == expr.trim();
        ss_row = ss_row.child(
            crate::theme::value_button(name)
                .variant(if active {
                    rune_kit::ButtonVariant::Neutral
                } else {
                    rune_kit::ButtonVariant::Outline
                })
                .pressed(active)
                .disabled(s.busy)
                .on_press(move |s: &mut State| {
                    s.query = rune::TextEdit::new(&apply);
                    s.saved_searches_open = false;
                    s.filter();
                })
                .build(kit)
                .max_w_full()
                .key(format!("quick-ss-{idx}")),
        );
    }
    ss_row
}

fn virtual_libraries(s: &State, lib: &crate::Library, p: Palette) -> El {
    let vl_names: Vec<_> = lib.virtual_libraries.keys().cloned().collect();
    let vl_labels: Vec<_> = std::iter::once("All books")
        .chain(lib.virtual_libraries.keys().map(String::as_str))
        .collect();
    let active_vl_idx = s
        .active_virtual_library
        .as_deref()
        .and_then(|active| vl_names.iter().position(|n| n == active).map(|i| i + 1))
        .unwrap_or(0);
    row()
        .key("vl-bar")
        .w_full()
        .center_y()
        .px(16.)
        .py(8.)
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
                    vl_names.get(idx - 1).cloned()
                };
                s.filter();
            },
        ))
        .child(button("vl-manage", "Manage…", p, !s.busy, |s, _| {
            let q = s.query.text.clone();
            s.open_tools();
            s.tools.open_virtual_libraries_tab(&q);
        }))
}

fn catalogue(
    s: &State,
    lib: &crate::Library,
    p: Palette,
    height: f32,
    overlays: &mut Vec<El>,
) -> El {
    let divider = |key: &'static str| {
        Divider::horizontal()
            .build(theme::kit_ref(p))
            .opacity(0.5)
            .key(key)
    };
    let mut filters = col()
        .w_full()
        .shrink_by(0.)
        .child(catalogue_filter_bar(s, lib, p, overlays))
        .child(divider("div-after-filter"));
    if s.saved_searches_open && !lib.saved_searches.is_empty() {
        filters = filters
            .child(saved_searches(s, lib, p))
            .child(divider("div-after-ss"));
    }
    if !lib.virtual_libraries.is_empty() || s.active_virtual_library.is_some() {
        filters = filters
            .child(virtual_libraries(s, lib, p))
            .child(divider("div-after-vl"));
    }
    let list = if s.matches.is_empty() {
        empty_catalogue(s, lib.books.is_empty(), p)
    } else if s.cover_grid {
        catalogue_grid(s, s.page_items(), p)
    } else {
        catalogue_table(s, lib, p)
    };
    let max_filter_height = if s.selected_books.is_empty() {
        height * 0.4
    } else if s.bulk_panel.is_some() && height < 680. {
        (height * 0.2).max(88.)
    } else {
        (height * 0.3).max(150.)
    };
    let filter_scroll = col()
        .key("catalogue-filters-scroll")
        .w_full()
        .max_h(max_filter_height)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(filters)
        .scroll_bar(theme::kit_ref(p));
    surface_card(p)
        .h_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .child(filter_scroll)
        .child(list)
        .child(divider("div-before-footer"))
        .child(catalogue_footer(s, lib, p))
}

fn details_hero(s: &State, book: &crate::Book, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let cover_thumb = if let Some(cover) = &s.cover {
        // Fit the frame to the jacket, keeping a usable target for unusual aspect ratios.
        let [w, h] = s.cover_natural_size;
        let scale = (88. / w).min(132. / h);
        let width = (w * scale).round().max(44.);
        let height = (h * scale).round().max(44.);
        IconButton::from_el(
            el().key("cover")
                .size(width, height)
                .radius(8.)
                .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit),
        )
        .variant(IconButtonVariant::Ghost)
        .size_px(width, height)
        .label("Preview cover full size")
        .on_press(|s: &mut State| s.open_cover_lightbox())
        .build(kit)
        .key("cover-preview-trigger")
        .radius(8.)
        .fill(p.surface_container_highest)
        .border(1., p.outline_variant)
        .shadow(2., 8., p.shadow)
    } else {
        col()
            .key("cover-placeholder")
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

    let mut hero_meta = col()
        .key("detail-hero-meta")
        .grow(1.)
        .min_w(0.)
        .items_start()
        .gap(4.)
        .child(
            heading(&book.title, 18., p)
                .wrap()
                .min_w(0.)
                .wrap_anywhere(),
        );

    let mut meta_links = col()
        .key("detail-meta-links")
        .w_full()
        .items_start()
        .gap(2.);
    if book.authors.is_empty() {
        meta_links = meta_links.child(muted("Unknown author", p).key("detail-author-empty"));
    } else {
        let mut authors_row = row().key("detail-authors-row").w_full().gap(8.).flex_wrap();
        for (i, author) in book.authors.iter().enumerate() {
            let a = author.clone();
            authors_row = authors_row.child(
                Link::new(author)
                    .variant(LinkVariant::Muted)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(author)
                    .a11y_label(format!("Filter by author {author}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("authors", &a);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key(format!("detail-author-{i}")),
            );
        }
        meta_links = meta_links.child(authors_row);
    }

    if let (Some(series_raw), Some(series_label)) = (&book.series, format_series_label(book)) {
        let sr = series_raw.clone();
        meta_links = meta_links.child(
            row().key("detail-series-row").w_full().child(
                Link::new(&series_label)
                    .variant(LinkVariant::Accent)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(&series_label)
                    .a11y_label(format!("Filter by series {series_raw}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("series", &sr);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key("detail-series"),
            ),
        );
    }
    if let Some(pub_name) = book.extra.get("publisher").and_then(|v| v.first()) {
        let pn = pub_name.clone();
        meta_links = meta_links.child(
            row().key("detail-publisher-row").w_full().child(
                Link::new(pub_name)
                    .variant(LinkVariant::Muted)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(pub_name)
                    .a11y_label(format!("Filter by publisher {pub_name}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("publisher", &pn);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key("detail-publisher"),
            ),
        );
    }
    hero_meta = hero_meta.child(meta_links);
    if let Some(stars) = format_rating_stars(book) {
        hero_meta = hero_meta.child(
            text(stars)
                .key("detail-rating")
                .font(TextStyle::new(13., 600.))
                .color(p.primary),
        );
    }
    if !book.tags.is_empty() {
        let mut tags = row()
            .key("detail-tags-row")
            .w_full()
            .gap(4.)
            .pt(4.)
            .flex_wrap();
        let limit = if s.details_tags_expanded {
            book.tags.len()
        } else {
            8
        };
        for (i, tag) in book.tags.iter().take(limit).enumerate() {
            let t = tag.clone();
            tags = tags.child(
                crate::theme::value_button(tag)
                    .variant(rune_kit::ButtonVariant::Neutral)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| s.filter_by_field("tags", &t))
                    .build(kit)
                    .max_w_full()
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
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.details_tags_expanded = !s.details_tags_expanded)
                    .build(kit)
                    .key("detail-tags-toggle"),
            );
        }
        hero_meta = hero_meta.child(tags);
    }

    row().w_full().gap(12.).child(cover_thumb).child(hero_meta)
}

fn details_metadata_section(
    s: &State,
    lib: &crate::Library,
    book: &crate::Book,
    p: Palette,
) -> Option<El> {
    let kit = theme::kit_ref(p);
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
    if let Some(pages) = crate::catalogue::book_pages(book) {
        info_rows.push(("Pages".into(), pages.to_string()));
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
    let raw_ids = book
        .extra
        .get("identifiers")
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut id_map = std::collections::BTreeMap::new();
    for entry in raw_ids {
        if let Some((scheme, val)) = entry.split_once(':') {
            let k = scheme.trim().to_ascii_lowercase();
            let v = val.trim();
            if !k.is_empty() && !v.is_empty() {
                id_map.insert(k, v.to_owned());
            }
        }
    }
    let id_urls = bindery_providers::urls_from_identifiers(&id_map);
    let linked_schemes: std::collections::BTreeSet<String> = id_urls
        .iter()
        .map(|(_, scheme, _)| scheme.clone())
        .collect();
    let plain_ids: Vec<&str> = raw_ids
        .iter()
        .filter(|entry| {
            entry
                .split_once(':')
                .map(|(k, _)| k.trim().to_ascii_lowercase())
                .is_none_or(|k| !linked_schemes.contains(&k))
        })
        .map(String::as_str)
        .collect();
    if id_urls.is_empty() && !plain_ids.is_empty() {
        info_rows.push(("Identifiers".into(), plain_ids.join(", ")));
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

    if info_rows.is_empty() && id_urls.is_empty() && desc.is_none() {
        return None;
    }
    let mut meta_box = col()
        .key("detail-extra-meta")
        .w_full()
        .gap(8.)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Book details", p));
    if !info_rows.is_empty() {
        meta_box = meta_box.child(theme::metadata_list(info_rows, p).key("detail-meta-list"));
    }
    if !id_urls.is_empty() {
        let mut pills = row().w_full().min_w(0.).gap(4.).center_y().flex_wrap();
        for (idx, (name, id_type, url)) in id_urls.into_iter().enumerate() {
            let open_url = url.clone();
            let (label, tooltip) = match id_map.get(&id_type) {
                Some(val) if name.eq_ignore_ascii_case(&id_type) => {
                    (format!("{id_type}:{val}"), format!("Open {name}: {url}"))
                }
                Some(val) => (
                    format!("{name} ({id_type}:{val})"),
                    format!("Open {name}: {url}"),
                ),
                None => (name, url),
            };
            pills = pills.child(
                theme::value_button(label)
                    .variant(rune_kit::ButtonVariant::Outline)
                    .help(tooltip)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        match crate::actions::open_external_url(&open_url, tx) {
                            Ok(()) => s.clear_message(),
                            Err(e) => s.set_error(e),
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key(format!("detail-id-link-{idx}")),
            );
        }
        for (idx, raw) in plain_ids.into_iter().enumerate() {
            pills = pills.child(
                badge(raw, BadgeTone::Subtle, p)
                    .max_w_full()
                    .key(format!("detail-id-plain-{idx}")),
            );
        }
        meta_box = meta_box.child(
            col()
                .key("detail-identifiers")
                .w_full()
                .min_w(0.)
                .gap(4.)
                .child(muted("Identifiers", p))
                .child(pills),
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
                .key("detail-description")
                .font(TextStyle::new(12.5, 430.))
                .color(p.on_surface_variant)
                .wrap()
                .min_w(0.)
                .wrap_anywhere(),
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
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        s.details_description_expanded = !s.details_description_expanded
                    })
                    .build(kit)
                    .key("toggle-detail-desc"),
                ),
            );
        }
    }
    Some(meta_box)
}

fn details_formats_section(
    s: &State,
    book: &crate::Book,
    p: Palette,
    overlays: &mut Vec<El>,
) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let mut items = vec![
        Divider::horizontal()
            .build(kit)
            .opacity(0.5)
            .key("detail-formats-divider"),
        section("Formats & conversion", p).key("detail-formats-section"),
    ];
    if !book.formats.is_empty() {
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        let fmt_labels: Vec<&str> = book.formats.iter().map(|f| f.name.as_str()).collect();
        let formats =
            row()
                .key("detail-formats-row")
                .w_full()
                .child(theme::segmented_control_scroll(
                    "detail-formats",
                    "Book format",
                    &fmt_labels,
                    fmt_idx,
                    p,
                    !s.busy,
                    |s, idx, _| {
                        s.format = idx;
                        if !s.selected_format_convertible() {
                            s.conversion_visible = false;
                            s.convert_target_combo.close();
                        }
                    },
                ));
        let selected_fmt = book
            .formats
            .get(fmt_idx)
            .map(|f| f.name.as_str())
            .unwrap_or_default();
        let convertible = crate::format_is_convertible(selected_fmt);

        items.push(formats);
        items.push(
            row()
                .key("detail-convert-row")
                .w_full()
                .gap(8.)
                .flex_wrap()
                .child(
                    button(
                        "convert-library",
                        "Convert & add…",
                        p,
                        !s.busy && convertible,
                        |s, _| {
                            s.conversion_visible = !s.conversion_visible;
                            if !s.conversion_visible {
                                s.convert_target_combo.close();
                            }
                        },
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
            items.push(
                row()
                    .key("convert-disabled-note")
                    .child(muted("This format cannot be converted.", p)),
            );
        }
        if s.conversion_visible && convertible {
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
                            opt.detail = "Replaces existing".to_owned();
                        }
                        opt
                    })
                    .collect();
            let existing_formats: Vec<String> =
                book.formats.iter().map(|f| f.name.clone()).collect();
            let combo = theme::field_combobox(
                theme::FieldComboboxSpec {
                    key: "convert-target",
                    label: "Target format",
                    current_id: None,
                    current_label: None,
                    placeholder: "Choose target format…",
                    search_placeholder: format!("Search {} output formats…", options.len()),
                    width: None,
                    disabled: s.busy,
                    p,
                },
                &options,
                &s.convert_target_combo,
                |s: &mut State| &mut s.convert_target_combo,
                move |s: &mut State, picked: &str, _| {
                    if let Some(&ext) = bindery_formats::OUTPUT_FORMATS
                        .iter()
                        .find(|&&f| f.eq_ignore_ascii_case(picked))
                    {
                        let exists = existing_formats.iter().any(|f| f.eq_ignore_ascii_case(ext));
                        if exists {
                            s.request_conversion_replace(ext);
                        } else {
                            s.attach_conversion(ext);
                        }
                    }
                },
                overlays,
            )
            .w_full()
            .min_w(0.);
            items.push(
                theme::inset_panel(p)
                    .key("conversion-panel")
                    .child(section("Choose target format", p))
                    .child(combo)
                    .child(row().child(button(
                        "open-conversion-prefs",
                        "Conversion preferences…",
                        p,
                        !s.busy,
                        |s, _| s.open_conversion_preferences(),
                    ))),
            );
        }
    }

    if let Some(change) = &s.format_change {
        let confirm_label = match change {
            crate::attachments::FormatChange::Replace { .. } => "Replace format",
            crate::attachments::FormatChange::ConvertReplace { .. } => "Convert & replace",
            crate::attachments::FormatChange::Remove { .. } => "Move to trash",
        };
        items.push(
            col()
                .key("format-change-box")
                .w_full()
                .gap(8.)
                .child(
                    row().w_full().child(
                        button(
                            "attach-format",
                            "Add format…",
                            p,
                            !s.busy,
                            |s, tx: &mut rune::Tx| s.attach_format(tx),
                        )
                        .grow(1.),
                    ),
                )
                .child(theme::confirmation(
                    change.question(),
                    button("format-cancel", "Cancel", p, !s.busy, |s, _| {
                        s.format_change = None
                    }),
                    danger_button("format-confirm", confirm_label, p, !s.busy, true, |s, _| {
                        s.finish_format_change()
                    }),
                    p,
                )),
        );
    } else {
        let mut fmt_row = row()
            .key("format-actions-row")
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(
                button(
                    "attach-format",
                    "Add format…",
                    p,
                    !s.busy,
                    |s, tx: &mut rune::Tx| s.attach_format(tx),
                )
                .grow(1.),
            );
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        if let Some(format) = book.formats.get(fmt_idx) {
            let fmt = format.name.clone();
            fmt_row = fmt_row.child(
                button(
                    "remove-format",
                    "Remove format…",
                    p,
                    !s.busy,
                    move |s, _| {
                        if let (Some(root), Some(id)) = (s.root(), s.selected) {
                            s.format_change = Some(crate::attachments::FormatChange::Remove {
                                root,
                                id,
                                fmt: fmt.clone(),
                            });
                        }
                    },
                )
                .grow(1.),
            );
        }
        items.push(fmt_row);
    }
    items
}

fn open_detail_more_menu(book_id: i64, has_formats: bool, s: &mut State, tx: &mut rune::Tx) {
    if s.busy {
        return;
    }
    let menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("export-copy", "Save single format copy…").enabled(has_formats))
        .item(rune::PopupItem::new("embed", "Update metadata inside files").enabled(has_formats))
        .item(rune::PopupItem::new("recount-pages", "Recount pages").enabled(has_formats))
        .separator()
        .item(rune::PopupItem::new("copy-lib", "Copy to another library…"))
        .item(rune::PopupItem::new("move-lib", "Move to another library…"))
        .separator()
        .item(rune::PopupItem::new("copy-meta", "Copy details"))
        .item(rune::PopupItem::new("attachments", "Attached files…"));
    tx.popup_menu(
        menu,
        "detail-more-actions",
        move |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            match picked {
                Some("export-copy") => s.export_copy(tx),
                Some("embed") => s.embed_metadata_for(vec![book_id]),
                Some("recount-pages") => s.recount_pages_for(vec![book_id]),
                Some("copy-lib") => s.copy_books_to_library(tx, vec![book_id], false),
                Some("move-lib") => s.copy_books_to_library(tx, vec![book_id], true),
                Some("copy-meta") => s.copy_book_metadata(tx),
                Some("attachments") => s.open_attachments(),
                _ => {}
            }
        },
    );
}

fn details_files_section(s: &State, book: &crate::Book, p: Palette) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let book_id = book.id;
    let has_formats = !book.formats.is_empty();
    vec![
        Divider::horizontal()
            .build(kit)
            .opacity(0.5)
            .key("detail-files-divider"),
        section("Files & export", p).key("detail-files-section"),
        row()
            .key("detail-files-row")
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(
                button(
                    "save-to-disk",
                    "Export book…",
                    p,
                    !s.busy && has_formats,
                    |s, tx| s.save_to_disk(tx),
                )
                .grow(1.),
            )
            .child(
                button(
                    "open-folder",
                    "Show in folder",
                    p,
                    !s.busy,
                    |s, tx: &mut rune::Tx| s.open_book_folder(tx),
                )
                .grow(1.),
            ),
        row().key("detail-more-row").w_full().child(
            button(
                "detail-more-actions",
                "More actions…",
                p,
                !s.busy,
                move |s, tx| open_detail_more_menu(book_id, has_formats, s, tx),
            )
            .grow(1.),
        ),
    ]
}

fn details(s: &State, lib: &crate::Library, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let wrap_sidebar = |inner: El| {
        col()
            .w_full()
            .h_full()
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .pl(8.)
            .child(
                col()
                    .w_full()
                    .h_full()
                    .grow(1.)
                    .min_w(0.)
                    .min_h(0.)
                    .radius(14.)
                    .fill(p.surface_container_low)
                    .border(1., p.outline_variant)
                    .child(inner),
            )
    };
    if let Some(pane) = &s.attachments {
        return wrap_sidebar(crate::attachments::view(s, pane, p));
    }
    let outer_panel = col()
        .key("details")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(16.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let Some(book) = s.book() else {
        return wrap_sidebar(
            outer_panel
                .center()
                .child(muted("Select a book to view its details.", p).align(rune::Align::Center))
                .scroll_bar(kit),
        );
    };
    let book_id = book.id;
    let ann_count = book.extra.get("annotations").map_or(0, Vec::len);
    let ann_label = if ann_count > 0 {
        format!("Annotations ({ann_count})")
    } else {
        "Annotations".to_owned()
    };
    let mut panel = col()
        .w_full()
        .gap(8.)
        .shrink_by(0.)
        .child(details_hero(s, book, p));

    let has_formats = !book.formats.is_empty();
    if has_formats {
        panel = panel.child(
            row()
                .key("detail-primary-actions")
                .w_full()
                .gap(8.)
                .child(
                    filled_button("view-book", "Open", p, !s.busy, |s, tx| s.view_book(tx))
                        .grow(1.),
                )
                .child(
                    tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
                ),
        );
    } else {
        panel = panel
            .child(row().key("detail-primary-actions").w_full().child(
                tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
            ))
            .child(muted("No ebook formats attached yet.", p).key("detail-no-formats-note"));
    }
    if let Some(dev_name) = s.devices.connected_label() {
        let on_dev = s.on_device_book_ids.contains(&book.id);
        let send_label = if on_dev {
            format!("Re-send to {dev_name}")
        } else {
            format!("Send to {dev_name}")
        };
        panel = panel.child(
            row().key("detail-send-device-row").w_full().child(
                tonal_button(
                    "detail-send-device",
                    &send_label,
                    p,
                    !s.busy && has_formats,
                    |s, _| s.send_current_to_connected(),
                )
                .grow(1.),
            ),
        );
    }
    panel = panel.child(
        row().key("detail-annotations-row").w_full().child(
            button("detail-annotations", &ann_label, p, !s.busy, move |s, _| {
                s.open_annotations(Some(book_id))
            })
            .grow(1.),
        ),
    );
    if let Some(meta_box) = details_metadata_section(s, lib, book, p) {
        panel = panel.child(meta_box);
    }
    panel = panel
        .children(details_formats_section(s, book, p, overlays))
        .children(details_files_section(s, book, p))
        .child(
            Divider::horizontal()
                .build(kit)
                .opacity(0.5)
                .key("detail-remove-divider"),
        );
    panel = if s.confirming_removal {
        panel.child(
            theme::confirmation(
                format!(
                    "Move “{}” and its formats to the library trash?",
                    book.title
                ),
                button("cancel-remove", "Cancel", p, !s.busy, |s, _| {
                    s.confirming_removal = false
                }),
                danger_button(
                    "confirm-remove",
                    "Move to trash",
                    p,
                    !s.busy,
                    true,
                    |s, _| s.remove_book(),
                ),
                p,
            )
            .key("detail-confirm-remove"),
        )
    } else {
        panel.child(
            row().key("detail-remove-btn").w_full().child(
                danger_button(
                    "remove",
                    "Remove from library…",
                    p,
                    !s.busy,
                    false,
                    |s, _| s.confirming_removal = true,
                )
                .grow(1.),
            ),
        )
    };
    wrap_sidebar(outer_panel.child(panel).scroll_bar(kit))
}

pub(crate) fn file_output_formats() -> impl Iterator<Item = &'static str> {
    bindery_formats::OUTPUT_FORMATS
        .iter()
        .copied()
        .filter(|&ext| ext != "oeb")
}

fn ordered_output_formats(preferred: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = file_output_formats().collect();
    if let Some(pos) = out
        .iter()
        .position(|&ext| ext.eq_ignore_ascii_case(preferred))
    {
        let pref = out.remove(pos);
        out.insert(0, pref);
    }
    out
}
