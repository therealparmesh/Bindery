//! Native menu definitions and their navigation rules.
use crate::{State, dialog};
use rune::Tx;

impl State {
    // Open, refresh and embed leave the current workspace in place.
    fn dismiss_editor(&mut self) -> bool {
        if self.busy || !self.can_leave_editor() {
            return false;
        }
        self.editor = None;
        self.focused_inputs.clear();
        true
    }

    fn return_to_catalogue(&mut self) -> bool {
        if self.busy || !self.can_leave_editor() {
            return false;
        }
        self.leave_transient_screens();
        self.tools_visible = false;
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
            if s.dismiss_editor() {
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
            if s.dismiss_editor() {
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
            if s.library.is_some() && s.return_to_catalogue() {
                State::choose_books(tx);
            }
        },
    ),
    menu_entry(
        "File",
        "menu-add-folder",
        "Add Folder Recursively…",
        None,
        |s, tx| {
            if s.library.is_some() && s.return_to_catalogue() {
                tx.open_folder(
                    dialog("Choose a folder of books to import recursively"),
                    |s: &mut State, result, _| {
                        if let Some(dir) = s.picked(result) {
                            s.import_folder_recursive(&dir);
                        }
                    },
                );
            }
        },
    ),
    menu_entry("File", "menu-add-empty", "Add Empty Book", None, |s, _| {
        if s.library.is_some() && s.return_to_catalogue() {
            s.add_empty_book();
        }
    }),
    menu_entry(
        "File",
        "menu-import-purchased",
        "Import Purchased Books…",
        None,
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_protected();
            }
        },
    ),
    NativeMenuEntry::Separator("File"),
    menu_entry(
        "File",
        "menu-refresh",
        "Refresh Library",
        Some("mod+r"),
        |s, _| {
            if s.library.is_some() && s.dismiss_editor() {
                s.refresh();
            }
        },
    ),
    // Book menu
    menu_entry("Book", "menu-view-book", "View Book", None, |s, tx| {
        if !s.busy && s.selected.is_some() {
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
            if !s.busy && !s.selected_books.is_empty() && s.can_leave_editor() {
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
            if s.book().is_some_and(|b| !b.formats.is_empty()) && s.return_to_catalogue() {
                s.details_visible = true;
                s.conversion_visible = true;
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-embed-metadata",
        "Embed Metadata",
        None,
        |s, _| {
            if let Some(id) = s.selected
                && s.dismiss_editor()
            {
                s.embed_metadata_for(vec![id]);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-save-disk",
        "Save to Disk…",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
                s.save_to_disk(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-reveal-folder",
        "Reveal Book Folder",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
                s.open_book_folder(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-copy-metadata",
        "Copy Book Metadata",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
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
                s.details_visible = !s.details_visible;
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
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.full_text = Some(Default::default());
                s.clear_message();
            }
        },
    ),
    menu_entry(
        "View",
        "menu-cycle-theme",
        "Cycle Theme (Auto / Light / Dark)",
        None,
        |s, tx| {
            if !s.busy {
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
            if !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_tools();
            }
        },
    ),
    menu_entry("Tools", "menu-devices", "Devices", None, |s, _| {
        if !s.busy && s.can_leave_editor() {
            s.leave_transient_screens();
            s.tools_visible = false;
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
            if !s.busy && s.can_leave_editor() {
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
            s.shortcuts_open = !s.shortcuts_open;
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
