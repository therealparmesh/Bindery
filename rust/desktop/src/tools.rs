//! Library-wide editing and creation of custom metadata columns.
use crate::{
    State, Update,
    theme::{self, Palette},
    ui::{
        BadgeTone, badge, button, card, danger_button, elevated_card, field_label, filled_button,
        heading, headline, muted, section, segmented_control, text_field, tonal_button,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, row};
use rune_kit::{Sidebar, SidebarRow, SidebarSection};

#[path = "repair_ui.rs"]
mod repair_ui;
pub struct Tools {
    repair: repair_ui::RepairTools,
    catalog_title: TextEdit,
    catalog_fields: TextEdit,
    catalog_sort: TextEdit,
    label: TextEdit,
    name: TextEdit,
    kind: TextEdit,
    col_extra: TextEdit,
    kind_select_open: bool,
    multiple: bool,
    confirm_delete_column: Option<String>,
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
enum Tab {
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
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            repair: Default::default(),
            catalog_title: TextEdit::new("My books"),
            catalog_fields: TextEdit::new("all"),
            catalog_sort: TextEdit::new("id"),
            label: TextEdit::new(""),
            name: TextEdit::new(""),
            kind: TextEdit::new("text"),
            col_extra: TextEdit::new(""),
            kind_select_open: false,
            multiple: false,
            confirm_delete_column: None,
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
    pub(crate) fn open_bulk_tab(&mut self) {
        self.tab = Tab::Bulk;
    }
    pub(crate) fn open_columns_tab(&mut self) {
        self.confirm_delete_column = None;
        self.tab = Tab::Columns;
    }
    pub(crate) fn open_virtual_libraries_tab(&mut self, current_query: &str) {
        self.tab = Tab::VirtualLibraries;
        if self.vl_query.text.is_empty() && !current_query.trim().is_empty() {
            self.vl_query = TextEdit::new(current_query);
        }
    }
    pub(crate) fn open_saved_searches_tab(&mut self, current_query: &str) {
        self.tab = Tab::Searches;
        if !current_query.trim().is_empty() {
            self.search_query = TextEdit::new(current_query);
        }
    }
    pub(crate) fn open_manage_category(&mut self, field: &str, value: &str) {
        self.tab = Tab::Categories;
        self.cat_field = field.to_owned();
        self.cat_old = TextEdit::new(value);
        self.cat_new = TextEdit::new("");
    }
    pub(crate) fn open_preferences_tab(&mut self) {
        self.prefs.reload();
        self.tab = Tab::AddingPrefs;
    }
}
impl State {
    pub(crate) fn open_tools(&mut self) {
        self.tools_visible = true;
        self.devices.visible = false;
        self.devices.clear_conversion();
        self.conversion_editor = None;
        self.tools.bulk.confirm = None;
        self.tools.recover_folder = None;
        self.tools.check_report = None;
        self.tools.duplicate_groups = None;
        self.tools.confirm_empty_trash = false;
        self.tools.prefs.reload();
        self.message.clear();
        self.refresh_trash();
    }
    pub(crate) fn refresh_trash(&mut self) {
        if let Some(root) = self.root() {
            match bindery_catalogue::removed_formats(&root) {
                Ok(formats) => self.tools.removed_formats = formats,
                Err(e) => self.message = e.to_string(),
            }
            match bindery_catalogue::removed(&root) {
                Ok(ids) => self.tools.removed = ids,
                Err(e) => self.message = e.to_string(),
            }
        }
    }
    fn rebuild_library(&mut self) {
        let Some(path) = self.tools.recover_folder.take() else {
            return;
        };
        self.run("Rebuilding library database…", move || {
            let report = bindery_catalogue::recovery::restore(&path).map_err(|e| e.to_string())?;
            let mut message = format!("Recovered {} books.", report.books);
            if let Some(backup) = report.previous {
                message.push_str(&format!(
                    " Previous database saved at {}.",
                    backup.display()
                ));
            }
            if !report.problems.is_empty() {
                message.push_str(&format!(
                    " {} recovery issues: {}",
                    report.problems.len(),
                    report.problems.join(" • ")
                ));
            }
            Ok(Update::Catalogue(crate::Library::open(&path)?, message))
        });
    }
    fn save_search(&mut self, delete: bool) {
        let Some(root) = self.root() else {
            return;
        };
        let name = self.tools.search_name.text.trim().to_owned();
        let query = self.tools.search_query.text.clone();
        self.run("Updating saved searches…", move || {
            bindery_catalogue::saved::update(&root, &name, (!delete).then_some(query.as_str()))
                .map_err(|e| e.to_string())?;
            let msg = if delete {
                "Removed saved search"
            } else {
                "Saved search"
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("{msg} “{name}”."),
            ))
        });
    }
    fn save_virtual_library(&mut self, delete: bool) {
        let Some(root) = self.root() else {
            return;
        };
        let name = self.tools.vl_name.text.trim().to_owned();
        let query = self.tools.vl_query.text.clone();
        if delete && self.active_virtual_library.as_deref() == Some(name.as_str()) {
            self.active_virtual_library = None;
        }
        self.run("Updating virtual libraries…", move || {
            bindery_catalogue::saved::update_virtual_library(
                &root,
                &name,
                (!delete).then_some(query.as_str()),
            )
            .map_err(|e| e.to_string())?;
            let msg = if delete {
                "Removed virtual library"
            } else {
                "Saved virtual library"
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("{msg} “{name}”."),
            ))
        });
    }
    fn create_column(&mut self) {
        let Some(root) = self.root() else {
            return;
        };
        let (label, name, kind, multiple, extra) = (
            self.tools.label.text.clone(),
            self.tools.name.text.clone(),
            self.tools.kind.text.clone(),
            self.tools.multiple,
            self.tools.col_extra.text.clone(),
        );
        let display = match kind.trim() {
            "enumeration" => {
                let vals: Vec<String> = extra
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                serde_json::json!({ "enum_values": vals })
            }
            "composite" => serde_json::json!({ "composite_template": extra.trim() }),
            _ => serde_json::json!({}),
        };
        self.run("Adding custom column…", move || {
            bindery_catalogue::custom::create(&root, &label, &name, &kind, multiple, display)
                .map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("Added {name}. Open a book’s metadata to edit it."),
            ))
        });
    }
    fn delete_column(&mut self, key: String) {
        let Some(root) = self.root() else { return };
        self.tools.confirm_delete_column = None;
        self.run("Removing custom column…", move || {
            bindery_catalogue::custom::delete(&root, &key).map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("Removed custom column {key}."),
            ))
        });
    }
    fn apply_category_change(&mut self, delete: bool) {
        let Some(root) = self.root() else { return };
        let field = self.tools.cat_field.clone();
        let old = self.tools.cat_old.text.trim().to_owned();
        let new_val = (!delete)
            .then(|| self.tools.cat_new.text.trim().to_owned())
            .filter(|s| !s.is_empty());
        if old.is_empty() {
            self.message = "Choose an existing category value first.".into();
            return;
        }
        if !delete && new_val.is_none() {
            self.message = "Enter a new name, or choose Delete to remove it.".into();
            return;
        }
        self.run("Updating category across library…", move || {
            let count =
                bindery_catalogue::bulk::rename_category(&root, &field, &old, new_val.as_deref())
                    .map_err(|e| e.to_string())?;
            let msg = if let Some(rep) = &new_val {
                format!("Renamed “{old}” to “{rep}” across {count} book(s).")
            } else {
                format!("Removed “{old}” from {count} book(s).")
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg))
        });
    }
}
fn input(label: &str, edit: &TextEdit, field: fn(&mut State) -> &mut TextEdit, p: Palette) -> El {
    col()
        .w_full()
        .gap(4.)
        .child(field_label(label, p))
        .child(text_field(
            edit,
            format!("tools-{label}"),
            label,
            "",
            p,
            true,
            field,
        ))
}
pub fn view(s: &State, p: Palette, overlays: &mut Vec<El>) -> El {
    let ready = !s.busy;

    if s.library.is_none() {
        let mut recovery_card = card(p)
            .w(680.)
            .padding(20.)
            .child(heading("Library management", 17., p))
            .child(muted(
                "Create a new library or rebuild an existing library database from book metadata backups.",
                p,
            ));
        if let Some(path) = &s.tools.recover_folder {
            recovery_card = recovery_card
                .child(muted(
                    format!(
                        "Rebuild the library at {} from its book metadata backups? The current database will be saved alongside the rebuilt copy.",
                        path.display()
                    ),
                    p,
                ))
                .child(
                    row()
                        .gap(8.)
                        .child(filled_button(
                            "confirm-rebuild",
                            "Rebuild database",
                            p,
                            ready,
                            |s, _| s.rebuild_library(),
                        ))
                        .child(button("cancel-rebuild", "Cancel", p, ready, |s, _| {
                            s.tools.recover_folder = None
                        })),
                );
        } else {
            recovery_card = recovery_card.child(
                row()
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
                        |_, tx| {
                            tx.open_folder(
                                crate::dialog("Choose the library folder to recover"),
                                |s: &mut State, answer, _| {
                                    if let Some(path) = s.picked(answer) {
                                        s.tools.recover_folder = Some(path);
                                    }
                                },
                            );
                        },
                    )),
            );
        }
        return crate::theme::with_scroll_bar(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .gap(14.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.)
                        .child(headline("Library tools", p).grow(1.)),
                )
                .child(recovery_card)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
            p,
        );
    }

    let kit = theme::kit_ref(p);
    let nav_row =
        |key: &str, label: &str, active: bool, enabled: bool, action: fn(&mut State)| -> El {
            let mut r = SidebarRow::new(label).height(34.0).selected(active);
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
    let sidebar = card(p).w(232.).min_h(0.).padding(4.).child(
        Sidebar::new()
            .label("Library tools")
            .inset(6.0)
            .row_gap(2.0)
            .section(
                SidebarSection::new("Organize & edit")
                    .key("sec-organize")
                    .row(nav_row(
                        "bulk-edit",
                        "Bulk metadata edit",
                        s.tools.tab == Tab::Bulk,
                        ready,
                        |s| {
                            s.tools.bulk.confirm = None;
                            s.tools.tab = Tab::Bulk;
                        },
                    ))
                    .row(nav_row(
                        "manage-categories",
                        "Manage categories",
                        s.tools.tab == Tab::Categories,
                        ready,
                        |s| s.tools.tab = Tab::Categories,
                    ))
                    .row(nav_row(
                        "virtual-libraries",
                        "Virtual libraries",
                        s.tools.tab == Tab::VirtualLibraries,
                        ready,
                        |s| {
                            let q = s.query.text.clone();
                            s.tools.open_virtual_libraries_tab(&q);
                        },
                    ))
                    .row(nav_row(
                        "saved-searches",
                        "Saved searches",
                        s.tools.tab == Tab::Searches,
                        ready,
                        |s| {
                            s.tools.tab = Tab::Searches;
                            s.tools.search_query = TextEdit::new(&s.query.text);
                        },
                    ))
                    .row(nav_row(
                        "custom-columns",
                        "Custom columns",
                        s.tools.tab == Tab::Columns,
                        ready,
                        |s| {
                            s.tools.confirm_delete_column = None;
                            s.tools.tab = Tab::Columns;
                        },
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
                        |s| s.tools.tab = Tab::Library,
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
                        |s| {
                            s.tools.prefs.reload();
                            s.tools.tab = Tab::AddingPrefs;
                        },
                    ))
                    .row(nav_row(
                        "prefs-conversion",
                        "Conversion",
                        s.tools.tab == Tab::ConversionPrefs,
                        ready,
                        |s| {
                            s.tools.prefs.reload();
                            s.tools.tab = Tab::ConversionPrefs;
                        },
                    ))
                    .row(nav_row(
                        "prefs-metadata",
                        "Metadata download",
                        s.tools.tab == Tab::MetadataPrefs,
                        ready,
                        |s| {
                            s.tools.prefs.reload();
                            s.tools.tab = Tab::MetadataPrefs;
                        },
                    ))
                    .row(nav_row(
                        "export-settings",
                        "Export & plugboards…",
                        false,
                        ready && s.library.is_some(),
                        crate::export_settings::Editor::open,
                    )),
            )
            .build(kit),
    );

    let mut panel = col()
        .key(format!("tools-tab-{:?}", s.tools.tab))
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .gap(14.);

    match s.tools.tab {
        Tab::Catalogue => {
            panel = panel.child(
                card(p)
                    .padding(20.)
                    .gap(12.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.)
                            .child(heading("Generate catalogue", 18., p).grow(1.))
                            .child(badge(
                                format!("{} books in current search", s.matches.len()),
                                BadgeTone::Neutral,
                                p,
                            )),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(12.)
                            .child(
                                input(
                                    "Catalogue title",
                                    &s.tools.catalog_title,
                                    |s| &mut s.tools.catalog_title,
                                    p,
                                )
                                .grow(2.),
                            )
                            .child(
                                input(
                                    "Sort by",
                                    &s.tools.catalog_sort,
                                    |s| &mut s.tools.catalog_sort,
                                    p,
                                )
                                .grow(1.),
                            ),
                    )
                    .child(input(
                        "Fields (all or comma-separated names)",
                        &s.tools.catalog_fields,
                        |s| &mut s.tools.catalog_fields,
                        p,
                    ))
                    .child(muted(
                        "Sort options: id, title_sort, author_sort, rating, size, or timestamp.",
                        p,
                    ))
                    .child(
                        row()
                            .gap(8.)
                            .pt(4.)
                            .child(filled_button(
                                "save-catalogue",
                                "Save catalogue…",
                                p,
                                ready && !s.matches.is_empty(),
                                |s, tx| {
                                    let Some(lib) = &s.library else { return };
                                    let root = lib.root.clone();
                                    let ids: Vec<_> =
                                        s.matches.iter().map(|&i| lib.books[i].id).collect();
                                    let title = s.tools.catalog_title.text.clone();
                                    let fields = s.tools.catalog_fields.text.clone();
                                    let sort = s.tools.catalog_sort.text.clone();
                                    let options = rune::FileDialogOptions {
                                        file_name: Some("Catalogue.csv".to_owned()),
                                        ..crate::dialog(
                                            "Save catalogue as CSV, XML, BIB, EPUB, KEPUB, AZW3, MOBI or PDF",
                                        )
                                    };
                                    tx.save_file(options, move |s: &mut State, answer, _| {
                                        if let Some(out) = s.picked(answer) {
                                            s.run("Generating catalogue…", move || {
                                                bindery_catalogue::catalog::generate(
                                                    &root, &ids, &out, &title, &fields, &sort,
                                                )
                                                .map_err(|e| e.to_string())?;
                                                Ok(Update::Notice(format!(
                                                    "Saved catalogue of {} books to {}",
                                                    ids.len(),
                                                    out.display()
                                                )))
                                            });
                                        }
                                    });
                                },
                            ))
                            .child(button(
                                "leave-catalogue",
                                "Back to maintenance",
                                p,
                                ready,
                                |s, _| s.tools.tab = Tab::Library,
                            )),
                    ),
            );
        }
        Tab::Repair => {
            panel = panel.child(repair_ui::view(s, p));
        }
        Tab::Library => {
            let mut maint = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Maintenance & integrity", 17., p))
                .child(muted(
                    "Verify book files on disk, back up metadata OPFs, generate catalogues, or repair bibliographic metadata.",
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
                            ready && s.library.is_some(),
                            |s, _| s.tools.tab = Tab::Catalogue,
                        ))
                        .child(tonal_button(
                            "edition-repair",
                            "Repair ebook metadata…",
                            p,
                            ready,
                            |s, _| {
                                let has_checked = !s.selected_books.is_empty();
                                s.tools.repair.reset(has_checked);
                                s.tools.tab = Tab::Repair;
                            },
                        ))
                        .child(button(
                            "backup-library-metadata",
                            "Back up all book metadata",
                            p,
                            ready,
                            |s, _| {
                                if let Some(root) = s.root() {
                                    s.run("Writing book metadata backups…", move || {
                                        let saved = bindery_catalogue::backup_metadata(&root, true)
                                            .map_err(|e| e.to_string())?;
                                        Ok(Update::Catalogue(
                                            crate::Library::open(&root)?,
                                            format!("Wrote {} metadata backups", saved.len()),
                                        ))
                                    });
                                }
                            },
                        ))
                        .child(button(
                            "check-library-files",
                            "Check library files",
                            p,
                            ready && s.library.is_some(),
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
                            ready && s.library.is_some(),
                            |s, _| {
                                if let Some(lib) = &s.library {
                                    let groups = bindery_catalogue::bulk::find_duplicates(lib);
                                    s.message = if groups.is_empty() {
                                        "No duplicate books found.".into()
                                    } else {
                                        format!("Found {} duplicate group(s).", groups.len())
                                    };
                                    s.tools.duplicate_groups = Some(groups);
                                }
                            },
                        )),
                );

            if let Some(groups) = &s.tools.duplicate_groups {
                let mut dup_box = elevated_card(p)
                    .key("duplicate-groups-box")
                    .w_full()
                    .padding(14.)
                    .gap(8.);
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
                        dup_box = dup_box.child(
                            row()
                                .key(format!("dup-group-{i}"))
                                .w_full()
                                .center_y()
                                .gap(8.)
                                .child(
                                    muted(
                                        format!(
                                            "{} ({} books: {})",
                                            group.reason,
                                            ids.len(),
                                            ids.iter()
                                                .map(|id| format!("#{id}"))
                                                .collect::<Vec<_>>()
                                                .join(", ")
                                        ),
                                        p,
                                    )
                                    .grow(1.),
                                )
                                .child(tonal_button(
                                    &format!("dup-select-{i}"),
                                    "Select to merge",
                                    p,
                                    ready,
                                    move |s, _| {
                                        s.selected_books = ids.iter().copied().collect();
                                        s.select(ids.first().copied());
                                        s.tools_visible = false;
                                        s.confirming_merge = true;
                                        s.confirming_bulk_removal = false;
                                        s.bulk_convert_visible = false;
                                    },
                                )),
                        );
                    }
                }
                dup_box = dup_box.child(row().child(button(
                    "dismiss-duplicates",
                    "Dismiss",
                    p,
                    ready,
                    |s, _| s.tools.duplicate_groups = None,
                )));
                maint = maint.child(dup_box);
            }

            if let Some(report) = &s.tools.check_report {
                let total: usize = report.values().map(Vec::len).sum();
                let mut report_box = elevated_card(p).w_full().padding(14.).gap(6.);
                if total == 0 {
                    report_box = report_box.child(row().child(badge(
                        "No problems found in library files.",
                        BadgeTone::Success,
                        p,
                    )));
                } else {
                    report_box = report_box.child(section("Library check report", p));
                    for &(key, label) in bindery_catalogue::check::REPORTS {
                        if let Some(items) = report.get(key)
                            && !items.is_empty()
                        {
                            report_box =
                                report_box.child(muted(format!("{label} ({})", items.len()), p));
                            for (name, path) in items.iter().take(12) {
                                report_box =
                                    report_box.child(muted(format!("  {name}: {path}"), p));
                            }
                            if items.len() > 12 {
                                report_box = report_box
                                    .child(muted(format!("  … and {} more", items.len() - 12), p));
                            }
                        }
                    }
                }
                report_box = report_box.child(row().child(button(
                    "dismiss-library-check",
                    "Dismiss report",
                    p,
                    ready,
                    |s, _| s.tools.check_report = None,
                )));
                maint = maint.child(report_box);
            }
            panel = panel.child(maint);

            let mut libraries_card = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Create, clone, or recover libraries", 17., p))
                .child(muted(
                    "Start an empty library, copy your custom columns and preferences to a new folder, or rebuild a database from OPF backups.",
                    p,
                ));
            if let Some(path) = &s.tools.recover_folder {
                libraries_card = libraries_card
                    .child(muted(
                        format!(
                            "Rebuild the library at {} from its book metadata backups? The current database will be saved alongside the rebuilt copy.",
                            path.display()
                        ),
                        p,
                    ))
                    .child(
                        row()
                            .gap(8.)
                            .child(filled_button(
                                "confirm-rebuild",
                                "Rebuild database",
                                p,
                                ready,
                                |s, _| s.rebuild_library(),
                            ))
                            .child(button("cancel-rebuild", "Cancel", p, ready, |s, _| {
                                s.tools.recover_folder = None
                            })),
                    );
            } else {
                libraries_card = libraries_card.child(
                    row()
                        .gap(8.)
                        .flex_wrap()
                        .child(button(
                            "import-folder-recursive",
                            "Add folder recursively…",
                            p,
                            ready && s.library.is_some(),
                            |_, tx| {
                                tx.open_folder(
                                    crate::dialog(
                                        "Choose a folder of ebooks to import recursively",
                                    ),
                                    |s: &mut State, answer, _| {
                                        if let Some(dir) = s.picked(answer) {
                                            s.tools_visible = false;
                                            s.import_folder_recursive(&dir);
                                        }
                                    },
                                );
                            },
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
                                        if let Some(target) = s.picked(answer) {
                                            s.run("Copying library settings…", move || {
                                                bindery_catalogue::recovery::clone_settings(
                                                    &root, &target,
                                                )
                                                .map_err(|e| e.to_string())?;
                                                Ok(Update::Notice(format!(
                                                    "Created an empty library at {}.",
                                                    target.display()
                                                )))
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
                            |_, tx| {
                                tx.open_folder(
                                    crate::dialog("Choose the library folder to recover"),
                                    |s: &mut State, answer, _| {
                                        if let Some(path) = s.picked(answer) {
                                            s.tools.recover_folder = Some(path);
                                        }
                                    },
                                );
                            },
                        )),
                );
            }
            panel = panel.child(libraries_card);

            if !s.tools.removed_formats.is_empty() || !s.tools.removed.is_empty() {
                let mut trash = card(p)
                    .padding(18.)
                    .gap(10.)
                    .child(heading("Library trash", 17., p))
                    .child(muted(
                        "Recently removed books and formats can be restored cleanly or permanently purged.",
                        p,
                    ));
                let mut items = row().w_full().gap(6.).flex_wrap();
                for (id, fmt) in &s.tools.removed_formats {
                    let id = *id;
                    let fmt = fmt.clone();
                    items = items.child(tonal_button(
                        &format!("restore-format-{id}-{fmt}"),
                        &format!("Restore {fmt} (book #{id})"),
                        p,
                        ready,
                        move |s, _| {
                            if let Some(root) = s.root() {
                                let fmt = fmt.clone();
                                s.run("Restoring format…", move || {
                                    bindery_catalogue::restore_format(&root, id, &fmt)
                                        .map_err(|e| e.to_string())?;
                                    Ok(Update::Catalogue(
                                        crate::Library::open(&root)?,
                                        format!("Restored {fmt} for book {id}"),
                                    ))
                                })
                            }
                        },
                    ));
                }
                for &id in &s.tools.removed {
                    items = items.child(tonal_button(
                        &format!("restore-{id}"),
                        &format!("Restore book #{id}"),
                        p,
                        ready,
                        move |s, _| s.restore_removed(id),
                    ));
                }
                trash = trash.child(items);
                if s.tools.confirm_empty_trash {
                    trash = trash.child(
                        row()
                            .key("trash-confirm-empty")
                            .gap(8.)
                            .child(danger_button(
                                "trash-empty-yes",
                                "Permanently empty trash",
                                p,
                                ready,
                                true,
                                |s, _| {
                                    s.tools.confirm_empty_trash = false;
                                    if let Some(root) = s.root() {
                                        s.run("Emptying library trash…", move || {
                                            let n = bindery_catalogue::bulk::empty_trash(&root)
                                                .map_err(|e| e.to_string())?;
                                            Ok(Update::Catalogue(
                                                crate::Library::open(&root)?,
                                                format!("Permanently removed {n} trashed item(s)."),
                                            ))
                                        });
                                    }
                                },
                            ))
                            .child(button("trash-empty-no", "Cancel", p, ready, |s, _| {
                                s.tools.confirm_empty_trash = false
                            })),
                    );
                } else {
                    trash = trash.child(
                        row()
                            .gap(8.)
                            .child(button(
                                "trash-restore-all",
                                "Restore all",
                                p,
                                ready,
                                |s, _| {
                                    if let Some(root) = s.root() {
                                        let books = s.tools.removed.clone();
                                        let fmts = s.tools.removed_formats.clone();
                                        s.run("Restoring all trashed items…", move || {
                                            let mut restored = 0usize;
                                            for id in books {
                                                if bindery_catalogue::restore_book(&root, id)
                                                    .is_ok()
                                                {
                                                    restored += 1;
                                                }
                                            }
                                            for (id, fmt) in fmts {
                                                if bindery_catalogue::restore_format(
                                                    &root, id, &fmt,
                                                )
                                                .is_ok()
                                                {
                                                    restored += 1;
                                                }
                                            }
                                            Ok(Update::Catalogue(
                                                crate::Library::open(&root)?,
                                                format!("Restored {restored} item(s) from trash."),
                                            ))
                                        });
                                    }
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
                panel = panel.child(trash);
            }
        }
        Tab::Searches => {
            let mut form = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Saved searches", 17., p))
                .child(muted(
                    "Save frequently used library search expressions for one-click filtering.",
                    p,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            input(
                                "Search name",
                                &s.tools.search_name,
                                |s| &mut s.tools.search_name,
                                p,
                            )
                            .grow(1.),
                        )
                        .child(
                            input(
                                "Search expression",
                                &s.tools.search_query,
                                |s| &mut s.tools.search_query,
                                p,
                            )
                            .grow(2.),
                        ),
                );
            let mut actions = row().gap(8.).child(filled_button(
                "save-search",
                "Save search",
                p,
                ready
                    && !s.tools.search_name.text.trim().is_empty()
                    && !s.tools.search_query.text.trim().is_empty(),
                |s, _| s.save_search(false),
            ));
            if let Some(lib) = &s.library
                && lib
                    .saved_searches
                    .contains_key(s.tools.search_name.text.trim())
            {
                actions = actions.child(danger_button(
                    "delete-search",
                    "Remove saved search",
                    p,
                    ready,
                    false,
                    |s, _| s.save_search(true),
                ));
            }
            form = form.child(actions);
            panel = panel.child(form);
            if let Some(lib) = &s.library
                && !lib.saved_searches.is_empty()
            {
                let mut list = card(p).padding(18.).child(section("Saved expressions", p));
                for (name, query) in &lib.saved_searches {
                    let (label, value) = (name.clone(), query.clone());
                    let apply = query.clone();
                    list = list.child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.)
                            .child(tonal_button(
                                &format!("open-search-{name}"),
                                name,
                                p,
                                ready,
                                move |s, _| {
                                    s.query = TextEdit::new(&apply);
                                    s.tools_visible = false;
                                    s.page = 0;
                                    s.filter();
                                },
                            ))
                            .child(muted(query, p).truncate().grow(1.))
                            .child(button(
                                &format!("edit-search-{name}"),
                                "Edit",
                                p,
                                ready,
                                move |s, _| {
                                    s.tools.search_name = TextEdit::new(&label);
                                    s.tools.search_query = TextEdit::new(&value);
                                },
                            )),
                    );
                }
                panel = panel.child(list);
            }
        }
        Tab::Columns => {
            let kit = theme::kit_ref(p);
            let col_types = [
                "text",
                "series",
                "rating",
                "bool",
                "int",
                "float",
                "datetime",
                "comments",
                "enumeration",
                "composite",
            ];
            let current_kind = s.tools.kind.text.trim();
            let type_select = rune_kit::Select::new("col-type", &col_types)
                .label("Column type")
                .current(Some(if current_kind.is_empty() {
                    "text"
                } else {
                    current_kind
                }))
                .appearance(rune_kit::SelectAppearance::Field)
                .width(150.)
                .open(s.tools.kind_select_open)
                .disabled(!ready)
                .on_toggle(|s: &mut State| s.tools.kind_select_open = !s.tools.kind_select_open)
                .on_close(|s: &mut State| s.tools.kind_select_open = false)
                .on_choose(|s: &mut State, picked: &str, _| {
                    s.tools.kind_select_open = false;
                    s.tools.kind = TextEdit::new(picked);
                })
                .build(kit, overlays);
            let mut create_card = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Create a custom metadata column", 17., p))
                .child(muted(
                    "Add your own structured field to every book in this library.",
                    p,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            input("Column title", &s.tools.name, |s| &mut s.tools.name, p).grow(1.),
                        )
                        .child(
                            input(
                                "Lookup name (lowercase)",
                                &s.tools.label,
                                |s| &mut s.tools.label,
                                p,
                            )
                            .grow(1.),
                        )
                        .child(
                            col()
                                .gap(4.)
                                .child(field_label("Type", p))
                                .child(type_select),
                        ),
                );
            if current_kind == "enumeration" {
                create_card = create_card.child(input(
                    "Allowed values (comma-separated)",
                    &s.tools.col_extra,
                    |s| &mut s.tools.col_extra,
                    p,
                ));
            } else if current_kind == "composite" {
                create_card = create_card.child(input(
                    "Template (e.g. {series} {series_index})",
                    &s.tools.col_extra,
                    |s| &mut s.tools.col_extra,
                    p,
                ));
            }
            panel = panel.child(
                create_card.child(
                    row()
                        .gap(14.)
                        .center_y()
                        .child(theme::switch_control(
                            "multiple-values",
                            "Multiple text values",
                            s.tools.multiple,
                            p,
                            ready,
                            |s| s.tools.multiple = !s.tools.multiple,
                        ))
                        .child(filled_button(
                            "save-column",
                            "Create column",
                            p,
                            ready
                                && !s.tools.name.text.is_empty()
                                && !s.tools.label.text.is_empty(),
                            |s, _| s.create_column(),
                        )),
                ),
            );
            if let Some(lib) = &s.library
                && !lib.custom_columns.is_empty()
            {
                let mut existing = card(p)
                    .key("existing-custom-columns")
                    .padding(18.)
                    .gap(10.)
                    .child(section("Existing custom columns", p));
                for col_info in &lib.custom_columns {
                    let key_del = col_info.key.clone();
                    let confirming =
                        s.tools.confirm_delete_column.as_deref() == Some(col_info.key.as_str());
                    let mut line = row()
                        .key(format!("col-row-{}", col_info.key))
                        .w_full()
                        .center_y()
                        .gap(8.)
                        .child(badge(&col_info.key, BadgeTone::Neutral, p))
                        .child(
                            muted(
                                format!(
                                    "{} · {}{}",
                                    col_info.name,
                                    col_info.kind,
                                    if col_info.multiple { " (multi)" } else { "" }
                                ),
                                p,
                            )
                            .grow(1.),
                        );
                    if confirming {
                        let k = key_del;
                        line = line
                            .child(danger_button(
                                &format!("confirm-del-col-{}", col_info.key),
                                "Confirm delete",
                                p,
                                ready,
                                true,
                                move |s, _| s.delete_column(k.clone()),
                            ))
                            .child(button(
                                &format!("cancel-del-col-{}", col_info.key),
                                "Cancel",
                                p,
                                ready,
                                |s, _| s.tools.confirm_delete_column = None,
                            ));
                    } else {
                        line = line.child(danger_button(
                            &format!("del-col-{}", col_info.key),
                            "Delete…",
                            p,
                            ready,
                            false,
                            move |s, _| s.tools.confirm_delete_column = Some(key_del.clone()),
                        ));
                    }
                    existing = existing.child(line);
                }
                panel = panel.child(existing);
            }
        }
        Tab::Categories => {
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
                    }
                },
            ));
            let form = card(p)
                .key("manage-categories-form")
                .padding(18.)
                .gap(12.)
                .child(heading("Manage categories", 17., p))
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
                            input("Existing value", &s.tools.cat_old, |s| &mut s.tools.cat_old, p)
                                .grow(1.),
                        )
                        .child(
                            input("New name (to rename)", &s.tools.cat_new, |s| &mut s.tools.cat_new, p)
                                .grow(1.),
                        ),
                )
                .child(
                    row()
                        .gap(8.)
                        .child(filled_button(
                            "cat-rename",
                            "Rename across library",
                            p,
                            ready
                                && !s.tools.cat_old.text.trim().is_empty()
                                && !s.tools.cat_new.text.trim().is_empty(),
                            |s, _| s.apply_category_change(false),
                        ))
                        .child(danger_button(
                            "cat-delete",
                            "Delete from library",
                            p,
                            ready && !s.tools.cat_old.text.trim().is_empty(),
                            false,
                            |s, _| s.apply_category_change(true),
                        )),
                );
            panel = panel.child(form);
            if let Some(lib) = &s.library {
                let all: Vec<usize> = (0..lib.books.len()).collect();
                let cats = lib.categories(&all);
                let items = match s.tools.cat_field.as_str() {
                    "authors" => &cats.authors,
                    "series" => &cats.series,
                    "publisher" => &cats.publishers,
                    _ => &cats.tags,
                };
                if !items.is_empty() {
                    let mut chips = row().w_full().gap(6.).flex_wrap();
                    for (i, (val, count)) in items.iter().take(60).enumerate() {
                        let picked = val.clone();
                        let active = s.tools.cat_old.text.trim().eq_ignore_ascii_case(val);
                        chips = chips.child(
                            rune_kit::Button::new(format!("{val} ({count})"))
                                .variant(if active {
                                    rune_kit::ButtonVariant::Neutral
                                } else {
                                    rune_kit::ButtonVariant::Outline
                                })
                                .control_size(rune_kit::ControlSize::Small)
                                .pressed(active)
                                .disabled(!ready)
                                .on_press(move |s: &mut State| {
                                    s.tools.cat_old = TextEdit::new(&picked);
                                })
                                .build(theme::kit_ref(p))
                                .key(format!("cat-val-{i}")),
                        );
                    }
                    panel = panel.child(
                        card(p)
                            .key("manage-categories-list")
                            .padding(18.)
                            .gap(8.)
                            .child(section("Existing values (click to select)", p))
                            .child(chips),
                    );
                }
            }
        }
        Tab::VirtualLibraries => {
            let mut form = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Virtual libraries", 17., p))
                .child(muted(
                    "Create named subsets of your library using any search expression. Active virtual libraries scope both the book list and Tag Browser.",
                    p,
                ))
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .child(
                            input("Virtual library name", &s.tools.vl_name, |s| &mut s.tools.vl_name, p)
                                .grow(1.),
                        )
                        .child(
                            input(
                                "Search expression",
                                &s.tools.vl_query,
                                |s| &mut s.tools.vl_query,
                                p,
                            )
                            .grow(2.),
                        ),
                );
            let mut actions = row().gap(8.).child(filled_button(
                "save-vl",
                "Save virtual library",
                p,
                ready
                    && !s.tools.vl_name.text.trim().is_empty()
                    && !s.tools.vl_query.text.trim().is_empty(),
                |s, _| s.save_virtual_library(false),
            ));
            if let Some(lib) = &s.library
                && lib
                    .virtual_libraries
                    .contains_key(s.tools.vl_name.text.trim())
            {
                actions = actions.child(danger_button(
                    "delete-vl",
                    "Remove virtual library",
                    p,
                    ready,
                    false,
                    |s, _| s.save_virtual_library(true),
                ));
            }
            form = form.child(actions);
            panel = panel.child(form);
            if let Some(lib) = &s.library
                && !lib.virtual_libraries.is_empty()
            {
                let mut list = card(p)
                    .padding(18.)
                    .child(section("Saved virtual libraries", p));
                for (name, query) in &lib.virtual_libraries {
                    let (label, value) = (name.clone(), query.clone());
                    let apply_name = name.clone();
                    let active = s.active_virtual_library.as_deref() == Some(name.as_str());
                    list = list.child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.)
                            .child(
                                rune_kit::Button::new(name)
                                    .variant(if active {
                                        rune_kit::ButtonVariant::Neutral
                                    } else {
                                        rune_kit::ButtonVariant::Outline
                                    })
                                    .control_size(rune_kit::ControlSize::Small)
                                    .pressed(active)
                                    .disabled(!ready)
                                    .on_press(move |s: &mut State| {
                                        s.active_virtual_library = Some(apply_name.clone());
                                        s.tools_visible = false;
                                        s.page = 0;
                                        s.filter();
                                    })
                                    .build(theme::kit_ref(p))
                                    .key(format!("open-vl-{name}")),
                            )
                            .child(muted(query, p).truncate().grow(1.))
                            .child(button(
                                &format!("edit-vl-{name}"),
                                "Edit",
                                p,
                                ready,
                                move |s, _| {
                                    s.tools.vl_name = TextEdit::new(&label);
                                    s.tools.vl_query = TextEdit::new(&value);
                                },
                            )),
                    );
                }
                panel = panel.child(list);
            }
        }
        Tab::Bulk => {
            panel = panel.child(crate::bulk_edit::view(s, p, overlays));
        }
        Tab::AddingPrefs => {
            panel = panel.child(crate::prefs_ui::adding_view(s, p));
        }
        Tab::ConversionPrefs => {
            panel = panel.child(crate::prefs_ui::conversion_view(s, p, overlays));
        }
        Tab::MetadataPrefs => {
            panel = panel.child(crate::prefs_ui::metadata_view(s, p, overlays));
        }
    }

    let content = if s.tools.tab == Tab::Repair {
        panel
    } else {
        crate::theme::with_scroll_bar(
            col()
                .key("tools-content-scroll")
                .grow(1.)
                .min_w(0.)
                .min_h(0.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(panel.shrink_by(0.)),
            p,
        )
    };

    row()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(16.)
        .child(sidebar)
        .child(content)
}
