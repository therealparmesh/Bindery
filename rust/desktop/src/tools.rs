//! Library tools, maintenance, custom columns, saved views, bulk metadata, and preferences.
use crate::{
    BulkPanel, State, Update,
    theme::{self, Palette},
    theme::{
        BadgeTone, badge, button, danger_button, filled_button, heading, headline, muted, section,
        segmented_control, text_field, title_sm, tonal_button,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, row};
use rune_kit::{Field, ScrollBar, Sidebar, SidebarRow, SidebarSection};

#[path = "repair_ui.rs"]
mod repair_ui;
pub(crate) struct Tools {
    repair: repair_ui::RepairTools,
    catalog_title: TextEdit,
    catalog_fields: TextEdit,
    catalog_sort: String,
    catalog_sort_select: rune_kit::SelectState,
    label: TextEdit,
    name: TextEdit,
    kind: String,
    col_extra: TextEdit,
    kind_select: rune_kit::SelectState,
    multiple: bool,
    confirm_delete_column: Option<String>,
    confirm_delete_category: Option<String>,
    cat_field: String,
    cat_old: TextEdit,
    cat_new: TextEdit,
    pub(crate) bulk: crate::bulk_edit::BulkState,
    pub(crate) prefs: crate::prefs_ui::PrefsState,
    tab: Tab,
    removed: Vec<i64>,
    removed_formats: Vec<(i64, String)>,
    search_name: TextEdit,
    search_query: TextEdit,
    vl_name: TextEdit,
    vl_query: TextEdit,
    recover_folder: Option<std::path::PathBuf>,
    pub(crate) check_report: Option<bindery_catalogue::check::Report>,
    pub(crate) duplicate_groups: Option<Vec<bindery_catalogue::bulk::DuplicateGroup>>,
    confirm_empty_trash: bool,
}
#[derive(Debug, PartialEq)]
pub(crate) enum Tab {
    Library,
    Columns,
    Categories,
    Searches,
    VirtualLibraries,
    Repair,
    Catalogue,
    Bulk,
    AddingPrefs,
    ConversionPrefs,
    MetadataPrefs,
    ExportPrefs,
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            repair: Default::default(),
            catalog_title: TextEdit::new("My books"),
            catalog_fields: TextEdit::new("all"),
            catalog_sort: "id".into(),
            catalog_sort_select: rune_kit::SelectState::new(),
            label: TextEdit::new(""),
            name: TextEdit::new(""),
            kind: "text".into(),
            col_extra: TextEdit::new(""),
            kind_select: rune_kit::SelectState::new(),
            multiple: false,
            confirm_delete_column: None,
            confirm_delete_category: None,
            cat_field: "tags".into(),
            cat_old: TextEdit::new(""),
            cat_new: TextEdit::new(""),
            bulk: Default::default(),
            prefs: Default::default(),
            tab: Tab::Library,
            removed: vec![],
            removed_formats: vec![],
            search_name: TextEdit::new(""),
            search_query: TextEdit::new(""),
            vl_name: TextEdit::new(""),
            vl_query: TextEdit::new(""),
            recover_folder: None,
            check_report: None,
            duplicate_groups: None,
            confirm_empty_trash: false,
        }
    }
}
impl Tools {
    pub(crate) fn set_repair_current_cover(
        &mut self,
        book_id: i64,
        image: Option<rune::Image>,
    ) -> bool {
        self.repair.set_current_cover(book_id, image)
    }
    pub(crate) fn has_open_popover(&self, has_library: bool) -> bool {
        (has_library && self.tab == Tab::Columns && self.kind_select.is_open())
            || (has_library && self.tab == Tab::Catalogue && self.catalog_sort_select.is_open())
            || (self.tab == Tab::MetadataPrefs && self.prefs.amazon_domain_select.is_open())
            || (self.tab == Tab::ConversionPrefs && self.prefs.output_format_combo.is_open())
            || (has_library && self.tab == Tab::Bulk && self.bulk.has_open_popover())
    }
    pub(crate) fn close_popovers(&mut self) {
        self.catalog_sort_select.close();
        self.kind_select.close();
        self.prefs.amazon_domain_select.close();
        self.prefs.output_format_combo.close();
        self.bulk.close_popovers();
    }
    fn clear_confirmations(&mut self) {
        self.confirm_empty_trash = false;
        self.confirm_delete_column = None;
        self.confirm_delete_category = None;
        self.recover_folder = None;
        self.bulk.confirm = None;
        self.repair.close_settings();
    }
    pub(crate) fn has_active_results(&self) -> bool {
        self.check_report.is_some()
            || self.duplicate_groups.is_some()
            || !self.bulk.sr_preview.is_empty()
            || !self.bulk.sr_step_preview.is_empty()
            || self.repair.has_active_session()
    }
    pub(super) fn set_tab(&mut self, tab: Tab) {
        self.close_popovers();
        self.clear_confirmations();
        if self.tab == Tab::Repair && tab != Tab::Repair {
            self.repair.reset(false);
        }
        self.tab = tab;
    }
    pub(crate) fn open_columns_tab(&mut self) {
        self.set_tab(Tab::Columns);
    }
    pub(crate) fn open_virtual_libraries_tab(&mut self, current_query: &str) {
        self.set_tab(Tab::VirtualLibraries);
        if self.vl_query.text.is_empty() && !current_query.trim().is_empty() {
            self.vl_query = TextEdit::new(current_query);
        }
    }
    pub(crate) fn open_saved_searches_tab(&mut self, current_query: &str) {
        self.set_tab(Tab::Searches);
        if !current_query.trim().is_empty() {
            self.search_query = TextEdit::new(current_query);
        }
    }
    pub(crate) fn open_manage_category(&mut self, field: &str, value: &str) {
        self.set_tab(Tab::Categories);
        self.cat_field = field.to_owned();
        self.cat_old = TextEdit::new(value);
        self.cat_new = TextEdit::new("");
    }
    pub(crate) fn select_preferences_tab(&mut self) {
        self.set_tab(Tab::AddingPrefs);
    }
    pub(crate) fn set_trash(&mut self, formats: Vec<(i64, String)>, ids: Vec<i64>) {
        if formats.is_empty() && ids.is_empty() {
            self.confirm_empty_trash = false;
        }
        self.removed_formats = formats;
        self.removed = ids;
    }
    #[cfg(test)]
    pub(crate) fn set_recover_folder(&mut self, path: Option<std::path::PathBuf>) {
        self.recover_folder = path;
    }
    #[cfg(test)]
    pub(crate) fn set_cat_old(&mut self, value: &str) {
        self.cat_old = TextEdit::new(value);
    }
}
impl State {
    pub(crate) fn open_conversion_preferences(&mut self) {
        self.open_tools();
        self.tools.set_tab(Tab::ConversionPrefs);
    }

    pub(crate) fn set_tools_tab(&mut self, tab: Tab) {
        let leaving_repair = self.tools.tab == Tab::Repair && tab != Tab::Repair;
        if is_global_pref_tab(&tab) && !self.tools.prefs.loaded {
            self.reload_prefs();
        }
        if tab == Tab::Bulk {
            if let Some(lib) = &self.library {
                let cols = lib.custom_columns.clone();
                self.tools.bulk.sync_custom_columns(&cols);
            }
            if !self.tools.bulk.sr_saved_loaded {
                self.tools.bulk.reload_sr_presets();
            }
        }
        self.tools.tab = tab;
        self.tools.close_popovers();
        self.tools.clear_confirmations();
        if leaving_repair {
            self.reset_repair();
        }
    }

    pub(crate) fn close_tools(&mut self) {
        self.tools_visible = false;
        self.tools.close_popovers();
        self.tools.clear_confirmations();
        self.tools.check_report = None;
        self.tools.duplicate_groups = None;
        self.tools.bulk.clear_sr_preview();
        self.reset_repair();
    }

    pub(crate) fn open_tools(&mut self) {
        self.tools_visible = true;
        self.close_devices();
        self.tools.clear_confirmations();
        self.tools.check_report = None;
        self.tools.duplicate_groups = None;
        self.tools.bulk.clear_sr_preview();
        self.tools.close_popovers();
        if self.tools.tab == Tab::Repair {
            self.reset_repair();
        }
        self.clear_message();
        if !self.tools.prefs.loaded {
            self.reload_prefs();
        }
        self.refresh_trash();
    }

    pub(crate) fn apply_library_check(&mut self, report: bindery_catalogue::check::Report) {
        let count: usize = report.values().map(Vec::len).sum();
        if count == 0 {
            self.set_success("No problems found in library files.");
        } else {
            self.set_error(format!(
                "Found {}.",
                theme::plural(count, "library file issue", "library file issues")
            ));
        }
        self.tools.check_report = Some(report);
    }

    pub(crate) fn calibre_migrated(
        &mut self,
        report: bindery_catalogue::preferences::MigrationReport,
    ) {
        let n_files = report.files_migrated.len();
        let n_libs = report.libraries_found.len();
        self.tools.prefs.migrated_libraries = report.libraries_found;
        if n_files > 0 {
            // apply_loaded_prefs keeps unsaved edits in each dirty section.
            self.tools.prefs.loaded = false;
            self.tag_browser_partition = crate::catalogue::TagBrowserPartitionConfig::load(
                self.library
                    .as_ref()
                    .and_then(|l| l.tag_browser_dont_collapse.as_deref()),
            );
            self.tools.bulk.sr_saved_loaded = false;
            self.tools.bulk.reload_sr_presets();
            self.devices.invalidate_settings_if_idle();
            self.devices.refresh_reading_apps();
            self.reload_xteink_if_idle();
            self.reload_prefs();
        }
        let msg = match (n_files, n_libs) {
            (0, 0) => "No settings were imported and no Calibre libraries were found.".into(),
            (0, l) => format!(
                "Found {}. No settings were imported.",
                theme::plural(l, "Calibre library", "Calibre libraries")
            ),
            (f, 0) => format!(
                "Imported {}.",
                theme::plural(f, "Calibre settings file", "Calibre settings files")
            ),
            (f, l) => format!(
                "Imported {} and found {}.",
                theme::plural(f, "Calibre settings file", "Calibre settings files"),
                theme::plural(l, "Calibre library", "Calibre libraries")
            ),
        };
        if n_files == 0 && n_libs == 0 {
            self.set_info(msg);
        } else {
            self.set_success(msg);
        }
    }

    fn reload_prefs(&mut self) {
        let has_migrated = !self.tools.prefs.migrated_libraries.is_empty();
        self.prefs_loader.request(has_migrated, |has_migrated| {
            Box::new(crate::prefs_ui::LoadedPrefs::load(has_migrated))
        });
    }
    pub(crate) fn refresh_trash(&mut self) {
        let Some(root) = self.root() else {
            self.tools.set_trash(Vec::new(), Vec::new());
            self.trash_loader.cancel();
            return;
        };
        self.trash_loader.request(root, |root| {
            let formats = bindery_catalogue::removed_formats(&root).map_err(|e| e.to_string())?;
            let ids = bindery_catalogue::removed(&root).map_err(|e| e.to_string())?;
            Ok(crate::TrashLoaded { root, formats, ids })
        });
    }
    fn rebuild_library(&mut self) {
        if self.busy {
            return;
        }
        let Some(path) = self.tools.recover_folder.take() else {
            return;
        };
        self.run("Rebuilding library database…", move || {
            let report = bindery_catalogue::recovery::restore(&path).map_err(|e| e.to_string())?;
            let mut message = format!(
                "Recovered {}.",
                theme::plural(report.books, "book", "books")
            );
            if let Some(backup) = report.previous {
                message.push_str(&format!(
                    " Previous database saved at {}.",
                    backup.display()
                ));
            }
            if !report.problems.is_empty() {
                message.push_str(&format!(
                    " {}: {}.",
                    theme::plural(report.problems.len(), "recovery issue", "recovery issues"),
                    report.problems.join("; ")
                ));
            }
            let level = if report.problems.is_empty() {
                theme::StatusLevel::Success
            } else {
                theme::StatusLevel::Error
            };
            Ok(Update::Catalogue(
                crate::Library::open(&path)?,
                message,
                level,
            ))
        });
    }
    fn save_named_query(&mut self, virtual_library: bool, delete: bool) {
        let Some(root) = self.root() else {
            return;
        };
        let (name, query) = if virtual_library {
            (
                self.tools.vl_name.text.trim().to_owned(),
                self.tools.vl_query.text.clone(),
            )
        } else {
            (
                self.tools.search_name.text.trim().to_owned(),
                self.tools.search_query.text.clone(),
            )
        };
        let (status, removed_verb, saved_verb) = if virtual_library {
            (
                "Updating virtual libraries…",
                "Removed virtual library",
                "Saved virtual library",
            )
        } else {
            (
                "Updating saved searches…",
                "Removed saved search",
                "Saved search",
            )
        };
        self.run(status, move || {
            let expr = (!delete).then_some(query.as_str());
            if virtual_library {
                bindery_catalogue::saved::update_virtual_library(&root, &name, expr)
            } else {
                bindery_catalogue::saved::update(&root, &name, expr)
            }
            .map_err(|e| e.to_string())?;
            let msg = if delete { removed_verb } else { saved_verb };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("{msg} “{name}”."),
                theme::StatusLevel::Success,
            ))
        });
    }
    fn create_column(&mut self) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else {
            return;
        };
        let (label, name, kind, multiple, extra) = (
            self.tools.label.text.trim().to_owned(),
            self.tools.name.text.trim().to_owned(),
            self.tools.kind.trim().to_owned(),
            self.tools.multiple,
            self.tools.col_extra.text.clone(),
        );
        let display = match kind.as_str() {
            "enumeration" => {
                let mut seen = std::collections::BTreeSet::new();
                let vals: Vec<String> = extra
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
                    .map(str::to_owned)
                    .collect();
                if vals.is_empty() {
                    self.set_error("Enter at least one allowed value for a fixed-choices column.");
                    return;
                }
                serde_json::json!({ "enum_values": vals })
            }
            "composite" => {
                let tmpl = extra.trim();
                if tmpl.is_empty() {
                    self.set_error("Enter a template for a computed column.");
                    return;
                }
                if let Err(e) = bindery_catalogue::template::validate(tmpl) {
                    self.set_error(format!("Invalid template: {e}"));
                    return;
                }
                serde_json::json!({ "composite_template": tmpl })
            }
            _ => serde_json::json!({}),
        };
        let is_composite = kind == "composite";
        self.run("Adding custom column…", move || {
            bindery_catalogue::custom::create(&root, &label, &name, &kind, multiple, display)
                .map_err(|e| e.to_string())?;
            let notice = if is_composite {
                format!("Added {name} (computed column).")
            } else {
                format!("Added {name}. Open a book’s metadata to edit it.")
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                notice,
                theme::StatusLevel::Success,
            ))
        });
    }
    fn delete_column(&mut self, key: String, name: String) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        self.tools.confirm_delete_column = None;
        self.run("Deleting custom column…", move || {
            bindery_catalogue::custom::delete(&root, &key).map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("Deleted custom column “{name}”."),
                theme::StatusLevel::Success,
            ))
        });
    }
    fn apply_category_change(&mut self, delete: bool) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        self.tools.confirm_delete_category = None;
        let field = self.tools.cat_field.clone();
        let old = self.tools.cat_old.text.trim().to_owned();
        let new_val = (!delete)
            .then(|| self.tools.cat_new.text.trim().to_owned())
            .filter(|s| !s.is_empty());
        if old.is_empty() {
            self.set_error("Choose an existing category value first.");
            return;
        }
        if !delete && new_val.is_none() {
            self.set_error("Enter a new name, or choose Delete to remove it.");
            return;
        }
        self.run("Updating category across library…", move || {
            let count =
                bindery_catalogue::bulk::rename_category(&root, &field, &old, new_val.as_deref())
                    .map_err(|e| e.to_string())?;
            let msg = if let Some(rep) = &new_val {
                format!(
                    "Renamed “{old}” to “{rep}” across {}.",
                    theme::plural(count, "book", "books")
                )
            } else {
                format!(
                    "Removed “{old}” from {}.",
                    theme::plural(count, "book", "books")
                )
            };
            let level = if count == 0 {
                theme::StatusLevel::Info
            } else {
                theme::StatusLevel::Success
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}
fn tool_field(
    key: &'static str,
    label: &str,
    edit: &TextEdit,
    ready: bool,
    accessor: fn(&mut State) -> &mut TextEdit,
    p: Palette,
) -> El {
    let kit = theme::kit_ref(p);
    Field::new()
        .label(label)
        .control(text_field(edit, key, label, "", p, ready, accessor))
        .build(kit)
}

fn open_recover_dialog(_: &mut State, tx: &mut rune::Tx) {
    tx.open_folder(
        crate::dialog("Choose the library folder to recover"),
        |s: &mut State, answer, _| {
            if s.busy || !s.tools_visible {
                return;
            }
            if let Some(path) = s.picked(answer) {
                s.tools.recover_folder = Some(path);
            }
        },
    );
}

fn recover_confirmation(path: &std::path::Path, ready: bool, p: Palette) -> El {
    rune_kit::Callout::warning()
        .description(format!(
            "Rebuild the library at {} from its book metadata backups? The current database will be saved alongside the rebuilt copy.",
            path.display()
        ))
        .description_color(p.on_tertiary_container)
        .wrap_anywhere()
        .action(button("cancel-rebuild", "Cancel", p, ready, |s, _| {
            s.tools.recover_folder = None
        }))
        .action(filled_button("confirm-rebuild", "Rebuild database", p, ready, |s, _| s.rebuild_library()))
        .build(theme::kit_ref(p))
        .key("recover-confirm-box")
        .min_w(0.)
}

fn empty_library_view(s: &State, ready: bool, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let mut recovery_card = theme::page_card(p)
        .w_full()
        .max_w(720.)
        .child(heading("Library management", 18., p))
        .child(muted(
            "Create a new library or rebuild an existing library database from book metadata backups.",
            p,
        ));
    if let Some(path) = &s.tools.recover_folder {
        recovery_card = recovery_card.child(recover_confirmation(path, ready, p));
    } else {
        recovery_card = recovery_card.child(
            row()
                .key("recover-actions-row")
                .gap(8.)
                .child(filled_button(
                    "create-library",
                    "Create library…",
                    p,
                    ready,
                    |_, tx| State::open(tx, true),
                ))
                .child(tonal_button(
                    "choose-rebuild",
                    "Recover library from backups…",
                    p,
                    ready,
                    open_recover_dialog,
                )),
        );
    }
    col()
        .key("tools-empty-scroll")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .gap(16.)
                .shrink_by(0.)
                .child(headline("Library tools", p))
                .child(recovery_card),
        )
        .scroll_bar(kit)
}

fn tools_sidebar(s: &State, ready: bool, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let nav_row =
        |key: &str, label: &str, active: bool, enabled: bool, action: fn(&mut State)| -> El {
            let mut r = SidebarRow::new(label).height(30.0).selected(active);
            if enabled {
                r = r.on_select(move |s: &mut State, _| action(s));
            }
            let el = r.build(kit).key(key.to_owned());
            if enabled {
                el
            } else {
                el.disabled(true).opacity(0.42)
            }
        };
    let has_lib = s.library.is_some();
    col()
        .w(216.)
        .h_full()
        .shrink_by(0.)
        .min_h(0.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .child(
            Sidebar::new()
                .label("Library tools")
                .inset(8.0)
                .row_gap(1.0)
                .section(
                    SidebarSection::new("Organize & edit")
                        .key("sec-organize")
                        .row(nav_row(
                            "bulk-edit",
                            "Bulk metadata edit",
                            s.tools.tab == Tab::Bulk,
                            ready && has_lib,
                            |s| s.set_tools_tab(Tab::Bulk),
                        ))
                        .row(nav_row(
                            "manage-categories",
                            "Manage categories",
                            s.tools.tab == Tab::Categories,
                            ready && has_lib,
                            |s| s.set_tools_tab(Tab::Categories),
                        ))
                        .row(nav_row(
                            "virtual-libraries",
                            "Virtual libraries",
                            s.tools.tab == Tab::VirtualLibraries,
                            ready && has_lib,
                            |s| {
                                s.set_tools_tab(Tab::VirtualLibraries);
                                if s.tools.vl_query.text.is_empty()
                                    && !s.query.text.trim().is_empty()
                                {
                                    s.tools.vl_query = TextEdit::new(&s.query.text);
                                }
                            },
                        ))
                        .row(nav_row(
                            "saved-searches",
                            "Saved searches",
                            s.tools.tab == Tab::Searches,
                            ready && has_lib,
                            |s| {
                                s.set_tools_tab(Tab::Searches);
                                if s.tools.search_query.text.trim().is_empty()
                                    && !s.query.text.trim().is_empty()
                                {
                                    s.tools.search_query = TextEdit::new(&s.query.text);
                                }
                            },
                        ))
                        .row(nav_row(
                            "custom-columns",
                            "Custom columns",
                            s.tools.tab == Tab::Columns,
                            ready && has_lib,
                            |s| s.set_tools_tab(Tab::Columns),
                        )),
                )
                .section(
                    SidebarSection::new("Maintenance")
                        .key("sec-maintenance")
                        .row(nav_row(
                            "library-settings",
                            "Maintenance & integrity",
                            matches!(s.tools.tab, Tab::Library | Tab::Catalogue | Tab::Repair),
                            ready,
                            |s| {
                                s.set_tools_tab(Tab::Library);
                                s.refresh_trash();
                            },
                        )),
                )
                .section(
                    SidebarSection::new("Preferences")
                        .key("sec-preferences")
                        .row(nav_row(
                            "prefs-adding",
                            "Adding books",
                            s.tools.tab == Tab::AddingPrefs,
                            ready,
                            |s| s.set_tools_tab(Tab::AddingPrefs),
                        ))
                        .row(nav_row(
                            "prefs-conversion",
                            "Conversion",
                            s.tools.tab == Tab::ConversionPrefs,
                            ready,
                            |s| s.set_tools_tab(Tab::ConversionPrefs),
                        ))
                        .row(nav_row(
                            "prefs-metadata",
                            "Metadata download",
                            s.tools.tab == Tab::MetadataPrefs,
                            ready,
                            |s| s.set_tools_tab(Tab::MetadataPrefs),
                        ))
                        .row(nav_row(
                            "prefs-export",
                            "Export",
                            s.tools.tab == Tab::ExportPrefs,
                            ready,
                            |s| s.set_tools_tab(Tab::ExportPrefs),
                        )),
                )
                .build(kit),
        )
}

const CATALOG_SORT_OPTIONS: [(&str, &str); 6] = [
    ("timestamp", "Date added"),
    ("title_sort", "Title"),
    ("author_sort", "Author"),
    ("rating", "Rating"),
    ("size", "File size"),
    ("id", "Book ID"),
];

fn catalogue_tab_view(s: &State, ready: bool, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let sort_options =
        CATALOG_SORT_OPTIONS.map(|(key, label)| rune_kit::SelectOption::new(key, label));
    let sort_select = theme::field_select(
        theme::FieldSelectSpec {
            key: "tools-catalog-sort".into(),
            label: "Sort by".into(),
            current: Some(s.tools.catalog_sort.as_str()),
            width: Some(180.),
            disabled: !ready,
            p,
        },
        sort_options,
        s.tools.catalog_sort_select,
        |s: &mut State| &mut s.tools.catalog_sort_select,
        |s: &mut State, picked: &str, _| {
            s.tools.catalog_sort = picked.to_owned();
        },
        overlays,
    );

    theme::page_card(p)
        .child(
            row()
                .w_full()
                .center_y()
                .flex_wrap()
                .gap(8.)
                .child(heading("Generate catalogue", 18., p).grow(1.))
                .child(badge(s.matches_scope_label(), BadgeTone::Neutral, p))
                .child(button(
                    "leave-catalogue",
                    "Back to maintenance",
                    p,
                    ready,
                    |s, _| s.set_tools_tab(Tab::Library),
                )),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(
                    tool_field(
                        "tools-catalog-title",
                        "Catalogue title",
                        &s.tools.catalog_title,
                        ready,
                        |s| &mut s.tools.catalog_title,
                        p,
                    )
                    .grow(1.)
                    .min_w(0.),
                )
                .child(
                    Field::new()
                        .label("Sort by")
                        .control(sort_select)
                        .build(kit)
                        .w(180.),
                ),
        )
        .child(
            Field::new()
                .label("Included fields")
                .control(text_field(
                    &s.tools.catalog_fields,
                    "tools-catalog-fields",
                    "Included fields",
                    "all, or e.g. title, authors, series, tags",
                    p,
                    ready,
                    |s| &mut s.tools.catalog_fields,
                ))
                .build(kit),
        )
        .child(row().gap(8.).pt(4.).child(filled_button(
            "save-catalogue",
            "Save catalogue…",
            p,
            ready && !s.matches.is_empty(),
            |s, tx| {
                let Some(lib) = &s.library else { return };
                let root = lib.root.clone();
                let ids: Vec<_> = s.matches.iter().map(|&i| lib.books[i].id).collect();
                let title = s.tools.catalog_title.text.clone();
                let fields = s.tools.catalog_fields.text.clone();
                let sort = s.tools.catalog_sort.clone();
                let options = rune::FileDialogOptions {
                    file_name: Some("Catalogue.csv".to_owned()),
                    ..crate::dialog("Save book catalogue")
                };
                tx.save_file(options, move |s: &mut State, answer, _| {
                    if s.busy || s.root().as_deref() != Some(root.as_path()) {
                        return;
                    }
                    if let Some(out) = s.picked(answer) {
                        s.run("Generating catalogue…", move || {
                            bindery_catalogue::catalog::generate(
                                &root, &ids, &out, &title, &fields, &sort,
                            )
                            .map_err(|e| e.to_string())?;
                            Ok(Update::Notice(
                                format!(
                                    "Saved catalogue of {} to {}.",
                                    theme::plural(ids.len(), "book", "books"),
                                    out.display()
                                ),
                                theme::StatusLevel::Success,
                            ))
                        });
                    }
                });
            },
        )))
}

fn library_maintenance_tab_view(s: &State, ready: bool, p: Palette) -> Vec<El> {
    vec![
        maintenance_card(s, ready, p),
        libraries_card(s, ready, p),
        trash_card(s, ready, p),
    ]
}

fn maintenance_card(s: &State, ready: bool, p: Palette) -> El {
    let mut maint = theme::page_card(p)
        .child(heading("Maintenance & integrity", 18., p))
        .child(muted(
            "Check library files, back up book details, export a book list, or repair metadata online.",
            p,
        ))
        .child(
            row()
                .gap(8.)
                .flex_wrap()
                .child(tonal_button(
                    "catalogue",
                    "Generate catalogue…",
                    p,
                    ready,
                    |s, _| s.set_tools_tab(Tab::Catalogue),
                ))
                .child(tonal_button(
                    "edition-repair",
                    "Repair ebook metadata…",
                    p,
                    ready,
                    |s, _| {
                        s.reset_repair();
                        s.set_tools_tab(Tab::Repair);
                    },
                ))
                .child(button(
                    "backup-library-metadata",
                    "Back up all book metadata",
                    p,
                    ready && s.library.as_ref().is_some_and(|l| !l.books.is_empty()),
                    |s, _| {
                        if let Some(root) = s.root() {
                            s.run("Writing book metadata backups…", move || {
                                let saved = bindery_catalogue::backup_metadata(&root, true)
                                    .map_err(|e| e.to_string())?;
                                let level = if saved.is_empty() {
                                    theme::StatusLevel::Info
                                } else {
                                    theme::StatusLevel::Success
                                };
                                Ok(Update::Catalogue(
                                    crate::Library::open(&root)?,
                                    format!(
                                        "Wrote {}.",
                                        theme::plural(
                                            saved.len(),
                                            "metadata backup",
                                            "metadata backups"
                                        )
                                    ),
                                    level,
                                ))
                            });
                        }
                    },
                ))
                .child(button(
                    "check-library-files",
                    "Check library files",
                    p,
                    ready,
                    |s, _| {
                        if let Some(root) = s.root() {
                            s.run("Checking library files…", move || {
                                let report = bindery_catalogue::check::library(&root)
                                    .map_err(|e| e.to_string())?;
                                Ok(Update::LibraryCheck(report))
                            });
                        }
                    },
                ))
                .child(button(
                    "find-duplicates",
                    "Find duplicate books",
                    p,
                    ready,
                    |s, _| {
                        if let Some(lib) = &s.library {
                            let groups = bindery_catalogue::bulk::find_duplicates(lib);
                            if groups.is_empty() {
                                s.set_success("No duplicate books found.");
                            } else {
                                s.set_info(format!(
                                    "Found {}.",
                                    theme::plural(
                                        groups.len(),
                                        "duplicate group",
                                        "duplicate groups"
                                    )
                                ));
                            }
                            s.tools.duplicate_groups = Some(groups);
                        }
                    },
                )),
        );

    if let Some(groups) = &s.tools.duplicate_groups {
        maint = maint.child(duplicate_groups(s.library.as_ref(), groups, ready, p));
    }
    if let Some(report) = &s.tools.check_report {
        maint = maint.child(check_report(report, ready, p));
    }
    maint
}

fn book_label(lib: Option<&crate::Library>, id: i64) -> String {
    match lib.and_then(|l| l.books.iter().find(|b| b.id == id)) {
        Some(b) if !b.title.trim().is_empty() => b.title.clone(),
        Some(_) => format!("Book {id}"),
        None => format!("Removed book {id}"),
    }
}

fn duplicate_groups(
    lib: Option<&crate::Library>,
    groups: &[bindery_catalogue::bulk::DuplicateGroup],
    ready: bool,
    p: Palette,
) -> El {
    let mut dup_box = theme::inset_panel(p).key("duplicate-groups-box");
    if groups.is_empty() {
        dup_box = dup_box.child(row().child(badge(
            "No duplicate books found in this library.",
            BadgeTone::Success,
            p,
        )));
    } else {
        dup_box = dup_box.child(section(
            &format!("Duplicate book groups ({})", groups.len()),
            p,
        ));
        for (i, group) in groups.iter().take(20).enumerate() {
            let ids = group.book_ids.clone();
            let titles: Vec<String> = ids.iter().map(|&id| book_label(lib, id)).collect();
            dup_box = dup_box.child(
                row()
                    .key(format!("dup-group-{i}"))
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        muted(
                            format!(
                                "{} ({}: {})",
                                group.reason,
                                theme::plural(ids.len(), "book", "books"),
                                titles.join(", ")
                            ),
                            p,
                        )
                        .min_w(0.)
                        .wrap_anywhere()
                        .grow(1.),
                    )
                    .child(tonal_button(
                        &format!("dup-select-{i}"),
                        "Select to merge",
                        p,
                        ready,
                        move |s, _| {
                            if let Some(&first) = ids.first() {
                                s.reveal_library_book(first);
                            } else {
                                s.close_tools();
                            }
                            s.set_selected_books(ids.iter().copied());
                            s.bulk_panel = Some(BulkPanel::Merge);
                        },
                    )),
            );
        }
        if groups.len() > 20 {
            dup_box = dup_box.child(
                muted(
                    format!("Showing the first 20 of {} duplicate groups.", groups.len()),
                    p,
                )
                .key("dup-groups-truncated"),
            );
        }
    }
    dup_box.child(row().key("dup-groups-dismiss-row").child(button(
        "dismiss-duplicates",
        "Dismiss",
        p,
        ready,
        |s, _| s.tools.duplicate_groups = None,
    )))
}

fn check_report(report: &bindery_catalogue::check::Report, ready: bool, p: Palette) -> El {
    let total: usize = report.values().map(Vec::len).sum();
    let mut report_box = theme::inset_panel(p).key("check-report-box");
    if total == 0 {
        report_box = report_box.child(row().key("check-report-ok").child(badge(
            "No problems found in library files.",
            BadgeTone::Success,
            p,
        )));
    } else {
        report_box = report_box.child(section("Library check report", p).key("check-report-title"));
        for &(key, label) in bindery_catalogue::check::REPORTS {
            if let Some(items) = report.get(key)
                && !items.is_empty()
            {
                report_box = report_box.child(
                    muted(format!("{label} ({})", items.len()), p)
                        .key(format!("check-report-cat-{key}")),
                );
                for (i, (name, path)) in items.iter().take(12).enumerate() {
                    report_box = report_box.child(
                        muted(format!("  {name}: {path}"), p)
                            .key(format!("check-report-item-{key}-{i}"))
                            .w_full()
                            .min_w(0.)
                            .wrap_anywhere(),
                    );
                }
                if items.len() > 12 {
                    report_box = report_box.child(
                        muted(format!("  … and {} more", items.len() - 12), p)
                            .key(format!("check-report-more-{key}")),
                    );
                }
            }
        }
    }
    report_box.child(row().key("check-report-dismiss-row").child(button(
        "dismiss-library-check",
        "Dismiss report",
        p,
        ready,
        |s, _| s.tools.check_report = None,
    )))
}

fn libraries_card(s: &State, ready: bool, p: Palette) -> El {
    let mut libraries_card = theme::page_card(p)
        .child(heading("Create, clone, or recover libraries", 18., p))
        .child(muted(
            "Start an empty library, copy your custom columns and preferences to a new folder, or rebuild a database from book metadata backups.",
            p,
        ));
    if let Some(path) = &s.tools.recover_folder {
        libraries_card = libraries_card.child(recover_confirmation(path, ready, p));
    } else {
        libraries_card = libraries_card.child(
            row()
                .key("recover-actions-row")
                .gap(8.)
                .flex_wrap()
                .child(button(
                    "import-folder-recursive",
                    "Add books from folder…",
                    p,
                    ready,
                    |_, tx| State::choose_book_folder(tx),
                ))
                .child(button(
                    "create-library",
                    "Create library…",
                    p,
                    ready,
                    |_, tx| State::open(tx, true),
                ))
                .child(button(
                    "clone-settings",
                    "Copy settings to new library…",
                    p,
                    ready,
                    |s, tx| {
                        let Some(root) = s.root() else {
                            return;
                        };
                        tx.open_folder(
                            crate::dialog("Choose an empty folder for the new library"),
                            move |s: &mut State, answer, _| {
                                if s.busy || s.root().as_deref() != Some(root.as_path()) {
                                    return;
                                }
                                if let Some(target) = s.picked(answer) {
                                    s.run("Copying library settings…", move || {
                                        bindery_catalogue::recovery::clone_settings(&root, &target)
                                            .map_err(|e| e.to_string())?;
                                        Ok(Update::Notice(
                                            format!(
                                                "Created an empty library at {}.",
                                                target.display()
                                            ),
                                            theme::StatusLevel::Success,
                                        ))
                                    });
                                }
                            },
                        );
                    },
                ))
                .child(button(
                    "choose-rebuild",
                    "Recover from backups…",
                    p,
                    ready,
                    open_recover_dialog,
                )),
        );
    }
    libraries_card
}

impl State {
    fn empty_library_trash(&mut self) {
        if self.busy {
            return;
        }
        self.tools.confirm_empty_trash = false;
        if let Some(root) = self.root() {
            self.run("Emptying library trash…", move || {
                let n = bindery_catalogue::bulk::empty_trash(&root).map_err(|e| e.to_string())?;
                let level = if n == 0 {
                    theme::StatusLevel::Info
                } else {
                    theme::StatusLevel::Success
                };
                Ok(Update::Catalogue(
                    crate::Library::open(&root)?,
                    format!(
                        "Permanently removed {}.",
                        theme::plural(n, "trashed item", "trashed items")
                    ),
                    level,
                ))
            });
        }
    }

    fn restore_all_trash(&mut self) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        let books = self.tools.removed.clone();
        let fmts: Vec<(i64, String, String)> = self
            .tools
            .removed_formats
            .iter()
            .map(|(id, fmt)| (*id, fmt.clone(), book_label(self.library.as_ref(), *id)))
            .collect();
        self.run("Restoring all trashed items…", move || {
            let mut restored = 0usize;
            let mut errors = Vec::new();
            for id in books {
                match bindery_catalogue::restore_book(&root, id) {
                    Ok(()) => restored += 1,
                    Err(e) => errors.push(format!("Removed book {id}: {e}")),
                }
            }
            for (id, fmt, title) in fmts {
                match bindery_catalogue::restore_format(&root, id, &fmt) {
                    Ok(()) => restored += 1,
                    Err(e) => errors.push(format!("{title} ({fmt}): {e}")),
                }
            }
            let (msg, level) = if errors.is_empty() {
                let level = if restored == 0 {
                    theme::StatusLevel::Info
                } else {
                    theme::StatusLevel::Success
                };
                (
                    format!(
                        "Restored {} from library trash.",
                        theme::plural(restored, "item", "items")
                    ),
                    level,
                )
            } else {
                (
                    format!(
                        "Restored {} from library trash ({}: {}).",
                        theme::plural(restored, "item", "items"),
                        theme::plural(errors.len(), "error", "errors"),
                        errors.join("; ")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}

fn trash_card(s: &State, ready: bool, p: Palette) -> El {
    if s.tools.removed_formats.is_empty() && s.tools.removed.is_empty() {
        return theme::page_card(p)
            .key("library-trash-empty")
            .gap(8.)
            .child(heading("Library trash is empty", 18., p))
            .child(muted(
                "Removed books and formats appear here so you can restore or permanently delete them later.",
                p,
            ));
    }
    let mut trash = theme::page_card(p)
        .key("library-trash-card")
        .child(heading("Library trash", 18., p))
        .child(muted(
            "Recently removed books and formats can be restored or permanently deleted.",
            p,
        ));
    let mut items = row().w_full().gap(8.).flex_wrap();
    for (id, fmt) in &s.tools.removed_formats {
        let id = *id;
        let fmt = fmt.clone();
        let title = book_label(s.library.as_ref(), id);
        let notice_title = title.clone();
        items = items.child(tonal_button(
            &format!("restore-format-{id}-{fmt}"),
            &format!("Restore {fmt} ({title})"),
            p,
            ready,
            move |s, _| {
                if let Some(root) = s.root() {
                    let fmt = fmt.clone();
                    let notice_title = notice_title.clone();
                    s.run("Restoring format…", move || {
                        bindery_catalogue::restore_format(&root, id, &fmt)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Catalogue(
                            crate::Library::open(&root)?,
                            format!("Restored {fmt} for {notice_title}."),
                            theme::StatusLevel::Success,
                        ))
                    })
                }
            },
        ));
    }
    for &id in &s.tools.removed {
        let label = format!("Restore book #{id}");
        items = items.child(tonal_button(
            &format!("restore-{id}"),
            &label,
            p,
            ready,
            move |s, _| s.restore_removed(id),
        ));
    }
    trash = trash.child(items);
    if s.tools.confirm_empty_trash {
        trash = trash.child(
            theme::confirmation(
                "Permanently delete all items in the library trash? This cannot be undone.".into(),
                button("trash-empty-no", "Cancel", p, ready, |s, _| {
                    s.tools.confirm_empty_trash = false
                }),
                danger_button(
                    "trash-empty-yes",
                    "Permanently empty trash",
                    p,
                    ready,
                    true,
                    |s, _| s.empty_library_trash(),
                ),
                p,
            )
            .key("trash-confirm-empty"),
        );
    } else {
        trash = trash.child(
            row()
                .key("trash-actions-row")
                .gap(8.)
                .child(button(
                    "trash-restore-all",
                    "Restore all",
                    p,
                    ready,
                    |s, _| {
                        s.restore_all_trash();
                    },
                ))
                .child(danger_button(
                    "trash-empty-start",
                    "Empty trash…",
                    p,
                    ready,
                    false,
                    |s, _| s.tools.confirm_empty_trash = true,
                )),
        );
    }
    trash
}

fn named_query_tab_view(s: &State, ready: bool, vl: bool, p: Palette) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let (name_edit, query_edit, items) = if vl {
        (
            &s.tools.vl_name,
            &s.tools.vl_query,
            s.library.as_ref().map(|lib| &lib.virtual_libraries),
        )
    } else {
        (
            &s.tools.search_name,
            &s.tools.search_query,
            s.library.as_ref().map(|lib| &lib.saved_searches),
        )
    };
    let (save_key, save_label, del_key, del_label, title, subtitle) = if vl {
        (
            "save-vl",
            "Save virtual library",
            "delete-vl",
            "Remove virtual library",
            "Virtual libraries",
            "Create named subsets of your library using any search query. Active virtual libraries filter both the book list and Tag browser.",
        )
    } else {
        (
            "save-search",
            "Save search",
            "delete-search",
            "Remove saved search",
            "Saved searches",
            "Save frequently used search queries for one-click filtering.",
        )
    };
    let (name_key, name_label, query_key) = if vl {
        ("tools-vl-name", "Virtual library name", "tools-vl-query")
    } else {
        ("tools-search-name", "Search name", "tools-search-query")
    };
    let (empty_key, list_key, list_heading, empty_msg) = if vl {
        (
            "virtual-libraries-empty",
            "virtual-libraries-list",
            "Saved virtual libraries",
            "No virtual libraries yet. Save one above to switch between focused subsets of your books.",
        )
    } else {
        (
            "saved-searches-empty",
            "saved-searches-list",
            "Saved queries",
            "No saved searches yet. Name a search query above to save it for quick filtering.",
        )
    };
    let (row_prefix, open_prefix, edit_prefix) = if vl {
        ("vl-row", "open-vl", "edit-vl")
    } else {
        ("saved-search-row", "open-search", "edit-search")
    };

    let mut actions = row().gap(8.).child(filled_button(
        save_key,
        save_label,
        p,
        ready && !name_edit.text.trim().is_empty() && !query_edit.text.trim().is_empty(),
        move |s, _| s.save_named_query(vl, false),
    ));
    if items.is_some_and(|map| map.contains_key(name_edit.text.trim())) {
        actions = actions.child(danger_button(
            del_key,
            del_label,
            p,
            ready,
            false,
            move |s, _| s.save_named_query(vl, true),
        ));
    }
    let name_acc: fn(&mut State) -> &mut TextEdit = if vl {
        |s| &mut s.tools.vl_name
    } else {
        |s| &mut s.tools.search_name
    };
    let query_acc: fn(&mut State) -> &mut TextEdit = if vl {
        |s| &mut s.tools.vl_query
    } else {
        |s| &mut s.tools.search_query
    };
    let mut cards = vec![
        theme::page_card(p)
            .child(heading(title, 18., p))
            .child(muted(subtitle, p))
            .child(
                row()
                    .w_full()
                    .gap(12.)
                    .child(
                        tool_field(name_key, name_label, name_edit, ready, name_acc, p)
                            .grow(1.)
                            .min_w(0.),
                    )
                    .child(
                        tool_field(query_key, "Search query", query_edit, ready, query_acc, p)
                            .grow(2.)
                            .min_w(0.),
                    ),
            )
            .child(actions),
    ];

    if let Some(map) = items {
        if map.is_empty() {
            cards.push(
                theme::page_card(p)
                    .key(empty_key)
                    .gap(8.)
                    .child(section(list_heading, p))
                    .child(muted(empty_msg, p)),
            );
        } else {
            let mut list = theme::page_card(p)
                .key(list_key)
                .child(section(list_heading, p));
            for (idx, (name, query)) in map.iter().enumerate() {
                let (label, value) = (name.clone(), query.clone());
                let open_btn = if vl {
                    let apply_name = name.clone();
                    let active = s.active_virtual_library.as_deref() == Some(name.as_str());
                    crate::theme::value_button(name)
                        .variant(if active {
                            rune_kit::ButtonVariant::Neutral
                        } else {
                            rune_kit::ButtonVariant::Outline
                        })
                        .control_size(rune_kit::ControlSize::Large)
                        .pressed(active)
                        .disabled(!ready)
                        .on_press(move |s: &mut State| {
                            s.active_virtual_library = Some(apply_name.clone());
                            s.close_tools();
                            s.filter();
                        })
                } else {
                    let apply = query.clone();
                    crate::theme::tonal_skin(
                        crate::theme::value_button(name).control_size(rune_kit::ControlSize::Large),
                        p,
                    )
                    .disabled(!ready)
                    .on_press(move |s: &mut State| {
                        s.query = TextEdit::new(&apply);
                        s.close_tools();
                        s.filter();
                    })
                };
                list = list.child(
                    row()
                        .key(format!("{row_prefix}-{idx}"))
                        .w_full()
                        .center_y()
                        .gap(8.)
                        .child(
                            open_btn
                                .build(kit)
                                .shrink()
                                .min_w(0.)
                                .max_w_full()
                                .key(format!("{open_prefix}-{idx}")),
                        )
                        .child(muted(query, p).min_w(0.).truncate().grow(1.).help(query))
                        .child(button(
                            &format!("{edit_prefix}-{idx}"),
                            "Edit",
                            p,
                            ready,
                            move |s, _| {
                                if vl {
                                    s.tools.vl_name = TextEdit::new(&label);
                                    s.tools.vl_query = TextEdit::new(&value);
                                } else {
                                    s.tools.search_name = TextEdit::new(&label);
                                    s.tools.search_query = TextEdit::new(&value);
                                }
                            },
                        )),
                );
            }
            cards.push(list);
        }
    }
    cards
}

const CUSTOM_COLUMN_TYPES: [(&str, &str); 10] = [
    ("text", "Text"),
    ("series", "Series"),
    ("rating", "Rating"),
    ("bool", "Yes / No"),
    ("int", "Whole number"),
    ("float", "Decimal number"),
    ("datetime", "Date"),
    ("comments", "Long text"),
    ("enumeration", "Fixed choices"),
    ("composite", "Computed template"),
];

pub(crate) fn custom_column_type_label(kind: &str) -> &str {
    CUSTOM_COLUMN_TYPES
        .iter()
        .find_map(|&(k, label)| (k == kind).then_some(label))
        .unwrap_or(kind)
}

fn custom_columns_tab_view(s: &State, ready: bool, p: Palette, overlays: &mut Vec<El>) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let mut cards = Vec::new();
    let type_options = CUSTOM_COLUMN_TYPES.map(|(k, label)| rune_kit::SelectOption::new(k, label));
    let current_kind = if s.tools.kind.trim().is_empty() {
        "text"
    } else {
        s.tools.kind.trim()
    };
    let type_select = theme::field_select(
        theme::FieldSelectSpec {
            key: "col-type".into(),
            label: "Column type".into(),
            current: Some(current_kind),
            width: Some(180.),
            disabled: !ready,
            p,
        },
        type_options,
        s.tools.kind_select,
        |s: &mut State| &mut s.tools.kind_select,
        |s: &mut State, kind: &str, _| {
            if s.tools.kind != kind {
                s.tools.kind = kind.to_owned();
                s.tools.col_extra = TextEdit::new("");
            }
            if kind != "text" && kind != "composite" {
                s.tools.multiple = false;
            }
        },
        overlays,
    );
    let mut create_card = theme::page_card(p)
        .child(heading("Create a custom metadata column", 18., p))
        .child(muted(
            "Pick a short lowercase lookup name (like shelf or status) to use in searches and templates.",
            p,
        ))
        .child(
            row()
                .w_full()
                .gap(12.)
                .flex_wrap()
                .child(
                    tool_field(
                        "tools-col-title",
                        "Column title",
                        &s.tools.name,
                        ready,
                        |s| &mut s.tools.name,
                        p,
                    )
                    .grow(1.)
                    .min_w(180.),
                )
                .child(
                    tool_field(
                        "tools-col-label",
                        "Lookup name",
                        &s.tools.label,
                        ready,
                        |s| &mut s.tools.label,
                        p,
                    )
                    .grow(1.)
                    .min_w(180.),
                )
                .child(
                    Field::new()
                        .label("Type")
                        .control(type_select)
                        .build(kit)
                        .w(180.),
                ),
        );
    if current_kind == "enumeration" {
        create_card = create_card.child(
            tool_field(
                "tools-col-extra",
                "Allowed values (comma-separated)",
                &s.tools.col_extra,
                ready,
                |s| &mut s.tools.col_extra,
                p,
            )
            .key("tools-col-extra-field"),
        );
    } else if current_kind == "composite" {
        create_card = create_card.child(
            tool_field(
                "tools-col-extra",
                "Template (e.g. {series} {series_index})",
                &s.tools.col_extra,
                ready,
                |s| &mut s.tools.col_extra,
                p,
            )
            .key("tools-col-extra-field"),
        );
    }
    let mut create_actions = row().key("tools-col-actions").gap(8.).center_y();
    if current_kind == "text" || current_kind == "composite" {
        let multi_label = if current_kind == "composite" {
            "Behaves like tags (comma-separated)"
        } else {
            "Multiple text values"
        };
        create_actions = create_actions.child(theme::switch_control(
            "multiple-values",
            multi_label,
            s.tools.multiple,
            p,
            ready,
            |s| s.tools.multiple = !s.tools.multiple,
        ));
    }
    let extra_valid = match current_kind {
        "enumeration" => s
            .tools
            .col_extra
            .text
            .split(',')
            .any(|v| !v.trim().is_empty()),
        "composite" => !s.tools.col_extra.text.trim().is_empty(),
        _ => true,
    };
    create_actions = create_actions.child(filled_button(
        "save-column",
        "Create column",
        p,
        ready
            && !s.tools.name.text.trim().is_empty()
            && !s.tools.label.text.trim().is_empty()
            && extra_valid,
        |s, _| s.create_column(),
    ));
    cards.push(create_card.child(create_actions));
    if let Some(lib) = &s.library {
        if lib.custom_columns.is_empty() {
            cards.push(
                theme::page_card(p)
                    .key("existing-custom-columns-empty")
                    .gap(8.)
                    .child(section("Existing custom columns", p))
                    .child(muted(
                        "No custom columns yet. Create one above to track extra fields like reading status, shelf location, or word count.",
                        p,
                    )),
            );
        } else {
            let mut existing = theme::page_card(p)
                .key("existing-custom-columns")
                .child(section("Existing custom columns", p));
            for col_info in &lib.custom_columns {
                let key_del = col_info.key.clone();
                let confirming =
                    s.tools.confirm_delete_column.as_deref() == Some(col_info.key.as_str());
                let type_badge = format!(
                    "{}{}",
                    custom_column_type_label(&col_info.kind),
                    if col_info.multiple { " (multiple)" } else { "" }
                );
                let mut line = row()
                    .key(format!("col-row-{}", col_info.key))
                    .w_full()
                    .min_w(0.)
                    .center_y()
                    .gap(8.)
                    .flex_wrap()
                    .child(title_sm(&col_info.name, p))
                    .child(badge(type_badge, BadgeTone::Neutral, p))
                    .child(muted(&col_info.key, p).grow(1.).min_w(0.));
                if confirming {
                    let k = key_del;
                    let col_name = col_info.name.clone();
                    existing = existing.child(line).child(
                        theme::confirmation(
                            format!("Delete custom column “{}”?", col_info.name),
                            button(
                                &format!("cancel-del-col-{}", col_info.key),
                                "Cancel",
                                p,
                                ready,
                                |s, _| s.tools.confirm_delete_column = None,
                            ),
                            danger_button(
                                &format!("confirm-del-col-{}", col_info.key),
                                "Delete column",
                                p,
                                ready,
                                true,
                                move |s, _| s.delete_column(k.clone(), col_name.clone()),
                            ),
                            p,
                        )
                        .key(format!("confirm-del-col-box-{}", col_info.key)),
                    );
                } else {
                    line = line.child(danger_button(
                        &format!("del-col-{}", col_info.key),
                        "Delete…",
                        p,
                        ready,
                        false,
                        move |s, _| s.tools.confirm_delete_column = Some(key_del.clone()),
                    ));
                    existing = existing.child(line);
                }
            }
            cards.push(existing);
        }
    }
    cards
}

fn manage_categories_tab_view(s: &State, ready: bool, p: Palette) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let mut cards = Vec::new();
    let field_keys = ["tags", "authors", "series", "publisher"];
    let field_idx = field_keys
        .iter()
        .position(|&k| k == s.tools.cat_field)
        .unwrap_or(0);
    let field_bar = row().child(segmented_control(
        "cat-field",
        "Category type",
        &["Tags", "Authors", "Series", "Publishers"],
        field_idx,
        p,
        ready,
        move |s, idx, _| {
            if let Some(&k) = field_keys.get(idx) {
                s.tools.cat_field = k.to_owned();
                s.tools.cat_old = TextEdit::new("");
                s.tools.cat_new = TextEdit::new("");
                s.tools.confirm_delete_category = None;
            }
        },
    ));
    let form = theme::page_card(p)
        .key("manage-categories-form")
        .child(heading("Manage categories", 18., p))
        .child(muted(
            "Rename or remove an author, series, tag, or publisher globally across your library.",
            p,
        ))
        .child(field_bar)
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(
                    tool_field(
                        "tools-cat-old",
                        "Existing value",
                        &s.tools.cat_old,
                        ready,
                        |s| &mut s.tools.cat_old,
                        p,
                    )
                    .grow(1.)
                    .min_w(0.),
                )
                .child(
                    tool_field(
                        "tools-cat-new",
                        "Rename to",
                        &s.tools.cat_new,
                        ready,
                        |s| &mut s.tools.cat_new,
                        p,
                    )
                    .grow(1.)
                    .min_w(0.),
                ),
        )
        .child({
            let current_old = s.tools.cat_old.text.trim();
            let confirming_delete = !current_old.is_empty()
                && s.tools.confirm_delete_category.as_deref() == Some(current_old);
            if confirming_delete {
                crate::theme::confirmation(
                    format!("Delete “{current_old}” from all books?"),
                    button("cat-delete-cancel", "Cancel", p, ready, |s, _| {
                        s.tools.confirm_delete_category = None;
                    }),
                    danger_button(
                        "cat-delete-confirm",
                        "Delete from library",
                        p,
                        ready,
                        true,
                        |s, _| s.apply_category_change(true),
                    ),
                    p,
                )
                .key("cat-confirm-delete")
            } else {
                row()
                    .key("cat-actions-row")
                    .gap(8.)
                    .child(filled_button(
                        "cat-rename",
                        "Rename across library",
                        p,
                        ready && !current_old.is_empty() && !s.tools.cat_new.text.trim().is_empty(),
                        |s, _| s.apply_category_change(false),
                    ))
                    .child(danger_button(
                        "cat-delete",
                        "Delete from library…",
                        p,
                        ready && !current_old.is_empty(),
                        false,
                        |s, _| {
                            let val = s.tools.cat_old.text.trim().to_owned();
                            if !val.is_empty() {
                                s.tools.confirm_delete_category = Some(val);
                            }
                        },
                    ))
            }
        });
    cards.push(form);

    let cats = s.all_categories();
    let items = match s.tools.cat_field.as_str() {
        "authors" => &cats.authors,
        "series" => &cats.series,
        "publisher" => &cats.publishers,
        _ => &cats.tags,
    };
    if items.is_empty() {
        cards.push(
            theme::page_card(p)
                .key("manage-categories-empty")
                .gap(8.)
                .child(section("Existing values", p))
                .child(muted("No values found for this category yet.", p)),
        );
    } else {
        let mut chips = row().w_full().gap(8.).flex_wrap();
        for (i, (val, count)) in items.iter().take(60).enumerate() {
            let picked = val.clone();
            let active = s.tools.cat_old.text.trim().eq_ignore_ascii_case(val);
            chips = chips.child(
                crate::theme::value_button(format!("{val} ({count})"))
                    .variant(if active {
                        rune_kit::ButtonVariant::Neutral
                    } else {
                        rune_kit::ButtonVariant::Outline
                    })
                    .pressed(active)
                    .disabled(!ready)
                    .on_press(move |s: &mut State| {
                        s.tools.cat_old = TextEdit::new(&picked);
                        s.tools.confirm_delete_category = None;
                    })
                    .build(kit)
                    .max_w_full()
                    .key(format!("cat-val-{i}")),
            );
        }
        let mut list_card = theme::page_card(p)
            .key("manage-categories-list")
            .child(section("Existing values", p))
            .child(chips);
        if items.len() > 60 {
            list_card = list_card.child(
                muted(
                    format!("Showing the first 60 of {} values.", items.len()),
                    p,
                )
                .key("manage-categories-truncated"),
            );
        }
        cards.push(list_card);
    }
    cards
}

fn handle_tools_key(s: &mut State, k: &rune::KeyEvent, _: &mut rune::Tx) -> bool {
    if s.shortcuts_open || s.has_open_popup_menu() || s.tools.has_open_popover(s.library.is_some())
    {
        return false;
    }
    if s.busy {
        if crate::ui::is_plain_escape(k) && s.tools.tab == Tab::Repair && s.library.is_some() {
            if s.tools.repair.cancel_model_download() {
                s.set_info("Canceling model download…");
                return true;
            }
            if s.tools.repair.cancel_lookup() {
                s.set_info("Canceling lookup…");
                return true;
            }
        }
        return false;
    }
    if crate::ui::is_plain_escape(k) {
        if s.library.is_none()
            && !is_global_pref_tab(&s.tools.tab)
            && s.tools.recover_folder.is_some()
        {
            s.tools.recover_folder = None;
            return true;
        }
        let has_trash_confirm = s.tools.confirm_empty_trash
            && (!s.tools.removed.is_empty() || !s.tools.removed_formats.is_empty());
        match s.tools.tab {
            Tab::Library
                if s.library.is_some()
                    && (has_trash_confirm || s.tools.recover_folder.is_some()) =>
            {
                s.tools.confirm_empty_trash = false;
                s.tools.recover_folder = None;
                return true;
            }
            Tab::Columns
                if s.library.as_ref().is_some_and(|lib| {
                    s.tools
                        .confirm_delete_column
                        .as_deref()
                        .is_some_and(|key| lib.custom_columns.iter().any(|c| c.key == key))
                }) =>
            {
                s.tools.confirm_delete_column = None;
                return true;
            }
            Tab::Categories if s.library.is_some() => {
                let current_old = s.tools.cat_old.text.trim();
                let active_confirm = !current_old.is_empty()
                    && s.tools.confirm_delete_category.as_deref() == Some(current_old);
                s.tools.confirm_delete_category = None;
                if active_confirm {
                    return true;
                }
            }
            Tab::Repair if s.library.is_some() && s.tools.repair.settings.is_some() => {
                s.tools.repair.close_settings();
                return true;
            }
            _ => {}
        }
        s.close_tools();
        return true;
    }
    false
}

fn is_global_pref_tab(tab: &Tab) -> bool {
    matches!(
        tab,
        Tab::AddingPrefs | Tab::ConversionPrefs | Tab::MetadataPrefs | Tab::ExportPrefs
    )
}

pub(crate) fn view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;

    let sidebar = tools_sidebar(s, ready, p);
    let content = if s.library.is_none() && !is_global_pref_tab(&s.tools.tab) {
        empty_library_view(s, ready, p)
    } else {
        let mut panel = col()
            .key(format!("tools-tab-{:?}", s.tools.tab))
            .w_full()
            .min_w(0.)
            .min_h(0.)
            .gap(16.);

        match s.tools.tab {
            Tab::Catalogue => panel = panel.child(catalogue_tab_view(s, ready, p, overlays)),
            Tab::Repair => panel = panel.child(repair_ui::view(s, p)),
            Tab::Library => panel = panel.children(library_maintenance_tab_view(s, ready, p)),
            Tab::Searches => panel = panel.children(named_query_tab_view(s, ready, false, p)),
            Tab::Columns => panel = panel.children(custom_columns_tab_view(s, ready, p, overlays)),
            Tab::Categories => panel = panel.children(manage_categories_tab_view(s, ready, p)),
            Tab::VirtualLibraries => {
                panel = panel.children(named_query_tab_view(s, ready, true, p))
            }
            Tab::Bulk => panel = panel.child(crate::bulk_edit::view(s, p, overlays)),
            Tab::AddingPrefs => panel = panel.child(crate::prefs_ui::adding_view(s, p)),
            Tab::ConversionPrefs => {
                panel = panel.child(crate::prefs_ui::conversion_view(s, p, overlays))
            }
            Tab::MetadataPrefs => {
                panel = panel.child(crate::prefs_ui::metadata_view(s, p, overlays))
            }
            Tab::ExportPrefs => panel = panel.child(crate::prefs_ui::export_view(s, p)),
        }

        col()
            .key("tools-content-scroll")
            .w_full()
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(panel.shrink_by(0.))
            .scroll_bar(kit)
    };

    row()
        .key("tools-layout")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(16.)
        .child(sidebar)
        .child(content)
        .key_layer(handle_tools_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, actions};
    use std::collections::BTreeMap;

    #[test]
    fn open_bulk_editor_delegates_to_open_tools_and_resets_stale_tool_state() {
        let dir = tempfile::tempdir().unwrap();
        let lib_path = dir.path().join("Library");
        actions::create(&lib_path).unwrap();
        bindery_catalogue::custom::create(
            &lib_path,
            "mood",
            "Mood",
            "text",
            false,
            serde_json::json!({}),
        )
        .unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib_path).unwrap());
        s.tools.check_report = Some(BTreeMap::from([(
            "missing",
            vec![("stale".into(), "detail".into())],
        )]));
        s.tools.duplicate_groups = Some(Vec::new());
        s.tools.confirm_empty_trash = true;
        s.tools.confirm_delete_column = Some("mood".into());
        s.tools
            .bulk
            .sr_preview
            .push((1, "before".into(), "after".into()));
        s.tools.prefs.loaded = false;

        s.open_bulk_editor();

        assert!(s.tools_visible);
        assert_eq!(s.tools.tab, Tab::Bulk);
        assert!(
            s.tools.check_report.is_none(),
            "open_bulk_editor must clear stale check_report via open_tools()"
        );
        assert!(
            s.tools.duplicate_groups.is_none(),
            "open_bulk_editor must clear stale duplicate_groups via open_tools()"
        );
        assert!(
            !s.tools.confirm_empty_trash && s.tools.confirm_delete_column.is_none(),
            "open_bulk_editor must clear stale tool confirmations via open_tools()"
        );
        assert!(s.tools.bulk.sr_preview.is_empty());
        assert!(
            s.tools.bulk.custom_values.contains_key("#mood"),
            "open_bulk_editor must sync custom columns for bulk editing"
        );
    }

    #[test]
    fn create_column_rejects_empty_enumeration_and_invalid_composite_templates() {
        let dir = tempfile::tempdir().unwrap();
        let lib_path = dir.path().join("Library");
        actions::create(&lib_path).unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib_path).unwrap());
        s.tools.name = TextEdit::new("Status");
        s.tools.label = TextEdit::new("status");
        s.tools.kind = "enumeration".into();
        s.tools.col_extra = TextEdit::new(" , ");
        s.create_column();
        assert!(!s.busy);
        assert_eq!(s.message_level, theme::StatusLevel::Error);
        assert!(s.message.contains("allowed value"), "{}", s.message);

        s.tools.kind = "composite".into();
        s.tools.col_extra = TextEdit::new("   ");
        s.create_column();
        assert!(!s.busy);
        assert_eq!(s.message_level, theme::StatusLevel::Error);
        assert!(s.message.contains("Enter a template"), "{}", s.message);

        s.tools.col_extra = TextEdit::new("{unclosed");
        s.create_column();
        assert!(!s.busy);
        assert_eq!(s.message_level, theme::StatusLevel::Error);
        assert!(s.message.contains("Invalid template"), "{}", s.message);

        // Busy guard returns immediately without overwriting status.
        s.clear_message();
        s.busy = true;
        s.create_column();
        assert!(s.message.is_empty());
        s.busy = false;

        // Enumeration creation deduplicates values case-insensitively while preserving first spelling.
        s.tools.name = TextEdit::new("Priority");
        s.tools.label = TextEdit::new("priority");
        s.tools.kind = "enumeration".into();
        s.tools.col_extra = TextEdit::new("High, medium, HIGH, , Medium, Low");
        s.create_column();
        crate::tests::drain_job(&mut s);
        let created = s
            .library
            .as_ref()
            .unwrap()
            .custom_columns
            .iter()
            .find(|c| c.key == "#priority")
            .expect("created #priority column");
        assert_eq!(created.enum_values, vec!["High", "medium", "Low"]);
    }

    #[test]
    fn calibre_migrated_reloads_tag_browser_partition() {
        let Some(_) = crate::tests::run_isolated_config(
            "tools::tests::calibre_migrated_reloads_tag_browser_partition",
            false,
        ) else {
            return;
        };
        let cfg = bindery_catalogue::preferences::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("gui.json"),
            r#"{"tags_browser_partition_method": "partition", "tags_browser_collapse_at": 17}"#,
        )
        .unwrap();

        let mut s = State::default();
        assert_eq!(s.tag_browser_partition.collapse_at, 100);
        s.calibre_migrated(bindery_catalogue::preferences::MigrationReport {
            files_migrated: vec!["gui.json".into()],
            libraries_found: vec![],
        });
        assert_eq!(s.tag_browser_partition.collapse_at, 17);
        assert_eq!(
            s.tag_browser_partition.method,
            crate::catalogue::PartitionMethod::Partition
        );
    }

    #[test]
    fn calibre_migrated_reloads_bulk_sr_presets_and_preserves_them_on_save() {
        let Some(_) = crate::tests::run_isolated_config(
            "tools::tests::calibre_migrated_reloads_bulk_sr_presets_and_preserves_them_on_save",
            false,
        ) else {
            return;
        };
        let cfg = bindery_catalogue::preferences::config_dir().unwrap();
        std::fs::create_dir_all(cfg.join("plugins")).unwrap();

        let mut s = State::default();
        // Opening Bulk S&R before migration populates the preset cache as empty.
        s.set_tools_tab(Tab::Bulk);
        assert!(s.tools.bulk.sr_saved_loaded);
        assert!(s.tools.bulk.sr_saved_queries.is_empty());

        // Simulate Calibre migration writing search_replace_queries.json and X4 plugin settings.
        std::fs::write(
            cfg.join("search_replace_queries.json"),
            serde_json::json!({
                "MigratedPreset": {
                    "name": "MigratedPreset",
                    "search_field": "title",
                    "search_mode": "Character match",
                    "search_for": "old",
                    "replace_with": "new",
                    "destination_field": "title",
                    "replace_mode": "Replace field"
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            cfg.join("plugins/xteink_wifi.json"),
            serde_json::json!({
                "endpoint": "http://192.168.1.44",
                "directory": "/Books"
            })
            .to_string(),
        )
        .unwrap();

        s.calibre_migrated(bindery_catalogue::preferences::MigrationReport {
            files_migrated: vec![
                "search_replace_queries.json".into(),
                "plugins/xteink_wifi.json".into(),
            ],
            libraries_found: vec![],
        });

        assert!(s.tools.bulk.sr_saved_loaded);
        assert_eq!(s.tools.bulk.sr_saved_queries.len(), 1);
        assert_eq!(s.tools.bulk.sr_saved_queries[0].name, "MigratedPreset");
        assert_eq!(s.tools.bulk.sr_saved_queries[0].step.search, "old");
        assert_eq!(s.tools.bulk.sr_saved_queries[0].step.replace, "new");
        assert_eq!(
            s.devices.xteink_settings(),
            ("http://192.168.1.44", "/Books")
        );

        // Saving a new preset must merge with and preserve the migrated preset.
        s.tools.bulk.sr_preset_name = TextEdit::new("LocalPreset");
        s.tools.bulk.sr_field = "title".into();
        s.tools.bulk.sr_search = TextEdit::new("foo");
        s.tools.bulk.sr_replace = TextEdit::new("bar");
        s.save_sr_preset();
        crate::tests::drain_job(&mut s);

        let mem_names: Vec<&str> = s
            .tools
            .bulk
            .sr_saved_queries
            .iter()
            .map(|q| q.name.as_str())
            .collect();
        assert_eq!(mem_names, vec!["LocalPreset", "MigratedPreset"]);

        let disk_names: Vec<String> = bindery_catalogue::bulk::load_search_replace_queries()
            .into_iter()
            .map(|q| q.name)
            .collect();
        assert_eq!(disk_names, vec!["LocalPreset", "MigratedPreset"]);
    }
}
