//! Native menu definitions and their navigation rules.
use crate::State;
use rune::Tx;

impl State {
    fn has_non_shortcuts_modal(&self) -> bool {
        self.cover_lightbox
            || self.has_open_popup_menu()
            || self.devices.has_conversion()
            || self.tools.bulk.confirm.is_some()
            || self.category_meta_dialog.is_some()
    }

    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.shortcuts_open || self.has_non_shortcuts_modal()
    }

    fn can_run_menu_action(&self) -> bool {
        !self.busy && !self.has_blocking_modal()
    }

    fn can_run_non_navigating_menu_action(&self) -> bool {
        self.can_run_menu_action() && self.duplicate_review.is_none()
    }

    fn can_leave_for_menu(&mut self) -> bool {
        self.can_run_menu_action() && self.can_leave_editor()
    }

    fn can_leave_for_non_navigating_menu(&mut self) -> bool {
        self.can_run_non_navigating_menu_action() && self.can_leave_editor()
    }

    // Refresh, embed, and recount leave the current workspace in place.
    fn dismiss_editor(&mut self) -> bool {
        if !self.can_leave_for_non_navigating_menu() {
            return false;
        }
        self.editor = None;
        true
    }

    fn return_to_catalogue(&mut self) -> bool {
        if !self.can_leave_for_menu() {
            return false;
        }
        self.leave_transient_screens();
        self.close_tools();
        self.close_devices();
        true
    }
}

enum NativeMenuEntry {
    Separator(&'static str),
    Action {
        menu: &'static str,
        id: &'static str,
        title: &'static str,
        accel: Option<&'static str>,
        action: fn(&mut State, &mut Tx),
    },
}

const fn menu_entry(
    menu: &'static str,
    id: &'static str,
    title: &'static str,
    accel: Option<&'static str>,
    action: fn(&mut State, &mut Tx),
) -> NativeMenuEntry {
    NativeMenuEntry::Action {
        menu,
        id,
        title,
        accel,
        action,
    }
}

const NATIVE_MENU_ENTRIES: &[NativeMenuEntry] = &[
    // File menu
    menu_entry(
        "File",
        "menu-open-library",
        "Open Library…",
        Some("mod+o"),
        |s, tx| {
            if s.can_leave_for_non_navigating_menu() {
                State::open(tx, false);
            }
        },
    ),
    menu_entry(
        "File",
        "menu-create-library",
        "Create Library…",
        Some("mod+shift+n"),
        |s, tx| {
            if s.can_leave_for_non_navigating_menu() {
                State::open(tx, true);
            }
        },
    ),
    NativeMenuEntry::Separator("File"),
    menu_entry(
        "File",
        "menu-add-books",
        "Add Books…",
        Some("mod+i"),
        |s, tx| {
            if s.library.is_some() && s.can_leave_for_non_navigating_menu() {
                State::choose_books(tx);
            }
        },
    ),
    menu_entry(
        "File",
        "menu-add-folder",
        "Add Books from Folder…",
        None,
        |s, tx| {
            if s.library.is_some() && s.can_leave_for_non_navigating_menu() {
                State::choose_book_folder(tx);
            }
        },
    ),
    menu_entry("File", "menu-add-empty", "Add Empty Book", None, |s, _| {
        if s.library.is_some() && s.return_to_catalogue() {
            s.add_empty_book();
        }
    }),
    NativeMenuEntry::Separator("File"),
    menu_entry(
        "File",
        "menu-refresh",
        "Refresh Library",
        Some("mod+r"),
        |s, _| {
            if s.library.is_some() && s.dismiss_editor() {
                s.refresh_explicit();
            }
        },
    ),
    // Book menu
    menu_entry("Book", "menu-view-book", "Open Book", None, |s, tx| {
        if s.can_run_non_navigating_menu_action() && s.selected.is_some() {
            s.view_book(tx);
        }
    }),
    menu_entry(
        "Book",
        "menu-edit-metadata",
        "Edit Metadata…",
        None,
        |s, _| {
            if s.selected.is_some() && s.return_to_catalogue() {
                s.edit();
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-bulk-edit",
        "Bulk Edit Selected…",
        None,
        |s, _| {
            if !s.selected_books.is_empty() && s.can_leave_for_menu() {
                s.leave_transient_screens();
                s.open_bulk_editor();
            }
        },
    ),
    NativeMenuEntry::Separator("Book"),
    menu_entry(
        "Book",
        "menu-convert-add",
        "Convert & Add Formats…",
        None,
        |s, _| {
            if s.first_convertible_format_index().is_some() && s.return_to_catalogue() {
                s.open_conversion_panel(false);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-embed-metadata",
        "Update Metadata Inside Files",
        None,
        |s, _| {
            if let Some(id) = s.selected
                && s.book().is_some_and(|b| !b.formats.is_empty())
                && s.dismiss_editor()
            {
                s.embed_metadata_for(vec![id]);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-recount-pages",
        "Recount Pages",
        None,
        |s, _| {
            let ids = if !s.selected_books.is_empty() {
                if s.any_selected_book_has_formats() {
                    s.selected_book_ids()
                } else {
                    Vec::new()
                }
            } else if let Some(id) = s.selected
                && s.book().is_some_and(|b| !b.formats.is_empty())
            {
                vec![id]
            } else {
                Vec::new()
            };
            if !ids.is_empty() && s.dismiss_editor() {
                s.recount_pages_for(ids);
            }
        },
    ),
    menu_entry("Book", "menu-save-disk", "Export Book…", None, |s, tx| {
        if s.can_run_non_navigating_menu_action() && s.book().is_some_and(|b| !b.formats.is_empty())
        {
            s.save_to_disk(tx);
        }
    }),
    menu_entry(
        "Book",
        "menu-reveal-folder",
        "Show in Folder",
        None,
        |s, tx| {
            if s.can_run_non_navigating_menu_action() && s.selected.is_some() {
                s.open_book_folder(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-copy-metadata",
        "Copy Details",
        None,
        |s, tx| {
            if s.can_run_non_navigating_menu_action() && s.selected.is_some() {
                s.copy_book_metadata(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-annotations",
        "Annotations…",
        None,
        |s, _| {
            if s.library.is_some() && s.return_to_catalogue() {
                s.open_annotations(s.selected);
            }
        },
    ),
    NativeMenuEntry::Separator("Book"),
    menu_entry(
        "Book",
        "menu-remove-book",
        "Remove from Library…",
        None,
        |s, _| {
            if s.selected.is_some() && s.return_to_catalogue() {
                s.details_visible = true;
                s.confirming_removal = true;
            }
        },
    ),
    // View menu
    menu_entry(
        "View",
        "menu-toggle-tag-browser",
        "Toggle Tag Browser",
        Some("mod+shift+t"),
        |s, _| {
            if s.library.is_some() && s.return_to_catalogue() {
                s.tag_browser_open = !s.tag_browser_open;
            }
        },
    ),
    menu_entry(
        "View",
        "menu-toggle-cover-grid",
        "Toggle Cover Grid",
        Some("mod+shift+g"),
        |s, _| {
            if s.library.is_some() && s.return_to_catalogue() {
                s.cover_grid = !s.cover_grid;
                s.refresh_grid_covers();
            }
        },
    ),
    menu_entry(
        "View",
        "menu-toggle-details",
        "Toggle Book Details",
        Some("mod+shift+d"),
        |s, _| {
            if s.library.is_some() && s.return_to_catalogue() {
                s.toggle_details_pane();
            }
        },
    ),
    NativeMenuEntry::Separator("View"),
    menu_entry(
        "View",
        "menu-find-book-text",
        "Find in Book Text…",
        Some("mod+shift+f"),
        |s, _| {
            if s.library.is_some() && s.return_to_catalogue() {
                s.full_text = Some(Default::default());
                s.clear_message();
            }
        },
    ),
    menu_entry(
        "View",
        "menu-cycle-theme",
        "Switch Appearance",
        None,
        |s, tx| {
            if s.can_run_menu_action() {
                s.cycle_theme(tx);
            }
        },
    ),
    // Tools menu
    menu_entry(
        "Tools",
        "menu-library-tools",
        "Library Tools",
        None,
        |s, _| {
            if s.can_leave_for_menu() {
                s.leave_transient_screens();
                s.open_tools();
            }
        },
    ),
    menu_entry("Tools", "menu-devices", "Devices", None, |s, _| {
        if s.can_leave_for_menu() {
            s.leave_transient_screens();
            s.close_tools();
            s.show_devices();
        }
    }),
    NativeMenuEntry::Separator("Tools"),
    menu_entry(
        "Tools",
        "menu-preferences",
        "Preferences…",
        Some("mod+comma"),
        |s, _| {
            if s.can_leave_for_menu() {
                s.leave_transient_screens();
                s.open_tools();
                s.tools.select_preferences_tab();
            }
        },
    ),
    // Help menu
    menu_entry(
        "Help",
        "menu-shortcuts",
        "Keyboard Shortcuts",
        Some("mod+slash"),
        |s, _| {
            if !s.busy && !s.has_non_shortcuts_modal() {
                s.shortcuts_open = !s.shortcuts_open;
            }
        },
    ),
];

pub(crate) fn native_menu_items() -> Vec<rune::MenuItem<State>> {
    NATIVE_MENU_ENTRIES
        .iter()
        .map(|entry| match *entry {
            NativeMenuEntry::Separator(menu) => rune::MenuItem::separator().menu(menu),
            NativeMenuEntry::Action {
                menu,
                id,
                title,
                accel,
                action,
            } => {
                let mut item = rune::MenuItem::new(title, action).id(id).menu(menu);
                if let Some(sc) = accel.and_then(|spec| spec.parse::<rune::Shortcut>().ok()) {
                    item = item.key_equivalent(sc).keys_first();
                }
                item
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn trigger_native_menu(state: &mut State, id: &str, tx: &mut Tx) -> bool {
    for entry in NATIVE_MENU_ENTRIES {
        if let NativeMenuEntry::Action {
            id: entry_id,
            action,
            ..
        } = *entry
            && entry_id == id
        {
            action(state, tx);
            return true;
        }
    }
    false
}
