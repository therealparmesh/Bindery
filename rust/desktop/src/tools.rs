//! Library-wide editing and creation of custom metadata columns.
use crate::{
    State, Update,
    theme::Palette,
    ui::{
        badge, button, card, chip_button, danger_button, elevated_card, field_label, filled_button,
        heading, headline, muted, section, sidebar_item, subtle_divider, text_field, tonal_button,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, row};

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
    multiple: bool,
    pub(crate) bulk: crate::bulk_edit::BulkState,
    tab: Tab,
    removed: Vec<i64>,
    removed_formats: Vec<(i64, String)>,
    search_name: TextEdit,
    search_query: TextEdit,
    vl_name: TextEdit,
    vl_query: TextEdit,
    recover_folder: Option<std::path::PathBuf>,
    pub(crate) check_report: Option<calibre_catalogue::check::Report>,
}
#[derive(PartialEq)]
enum Tab {
    Library,
    Columns,
    Searches,
    VirtualLibraries,
    Repair,
    Catalogue,
    Bulk,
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
            multiple: false,
            bulk: Default::default(),
            tab: Tab::Library,
            removed: vec![],
            removed_formats: vec![],
            search_name: TextEdit::new(""),
            search_query: TextEdit::new(""),
            vl_name: TextEdit::new(""),
            vl_query: TextEdit::new(""),
            recover_folder: None,
            check_report: None,
        }
    }
}
impl Tools {
    pub(crate) fn open_bulk_tab(&mut self) {
        self.tab = Tab::Bulk;
    }
    pub(crate) fn open_virtual_libraries_tab(&mut self, current_query: &str) {
        self.tab = Tab::VirtualLibraries;
        if self.vl_query.text.is_empty() && !current_query.trim().is_empty() {
            self.vl_query = TextEdit::new(current_query);
        }
    }
}
impl State {
    pub(crate) fn open_tools(&mut self) {
        self.tools_visible = true;
        self.devices.visible = false;
        self.tools.bulk.confirm = None;
        self.tools.recover_folder = None;
        self.tools.check_report = None;
        self.message.clear();
        self.refresh_trash();
    }
    pub(crate) fn refresh_trash(&mut self) {
        if let Some(root) = self.root() {
            match calibre_catalogue::removed_formats(&root) {
                Ok(formats) => self.tools.removed_formats = formats,
                Err(e) => self.message = e.to_string(),
            }
            match calibre_catalogue::removed(&root) {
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
            let report = calibre_catalogue::recovery::restore(&path).map_err(|e| e.to_string())?;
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
            calibre_catalogue::saved::update(&root, &name, (!delete).then_some(query.as_str()))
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
            calibre_catalogue::saved::update_virtual_library(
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
        let (label, name, kind, multiple) = (
            self.tools.label.text.clone(),
            self.tools.name.text.clone(),
            self.tools.kind.text.clone(),
            self.tools.multiple,
        );
        self.run("Adding custom column…", move || {
            calibre_catalogue::custom::create(
                &root,
                &label,
                &name,
                &kind,
                multiple,
                serde_json::json!({}),
            )
            .map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                format!("Added {name}. Open a book’s metadata to edit it."),
            ))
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
pub fn view(s: &State, p: Palette) -> El {
    let ready = !s.busy;

    if s.library.is_none() {
        let mut recovery_card = card(p)
            .w(680.)
            .padding(20.)
            .child(heading("Library management", 17., p))
            .child(muted(
                "Create a new calibre library or rebuild an existing library database from book metadata backups.",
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
                        |s, tx| s.open(tx, true),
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
        return col()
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
            });
    }

    let sidebar = card(p)
        .w(228.)
        .padding(12.)
        .gap(4.)
        .child(
            row()
                .px(8.)
                .pt(2.)
                .pb(4.)
                .child(section("Library tools", p)),
        )
        .child(sidebar_item(
            "library-settings",
            "Maintenance & integrity",
            matches!(s.tools.tab, Tab::Library | Tab::Catalogue | Tab::Repair),
            p,
            ready,
            |s, _| s.tools.tab = Tab::Library,
        ))
        .child(sidebar_item(
            "custom-columns",
            "Custom columns",
            s.tools.tab == Tab::Columns,
            p,
            ready,
            |s, _| s.tools.tab = Tab::Columns,
        ))
        .child(sidebar_item(
            "bulk-edit",
            "Bulk metadata edit",
            s.tools.tab == Tab::Bulk,
            p,
            ready,
            |s, _| {
                s.tools.bulk.confirm = None;
                s.tools.tab = Tab::Bulk;
            },
        ))
        .child(sidebar_item(
            "virtual-libraries",
            "Virtual libraries",
            s.tools.tab == Tab::VirtualLibraries,
            p,
            ready,
            |s, _| {
                let q = s.query.text.clone();
                s.tools.open_virtual_libraries_tab(&q);
            },
        ))
        .child(sidebar_item(
            "saved-searches",
            "Saved searches",
            s.tools.tab == Tab::Searches,
            p,
            ready,
            |s, _| {
                s.tools.tab = Tab::Searches;
                s.tools.search_query = TextEdit::new(&s.query.text);
            },
        ))
        .child(row().py(6.).child(subtle_divider(p)))
        .child(row().px(8.).pb(4.).child(section("Preferences", p)))
        .child(sidebar_item(
            "export-settings",
            "Export & plugboards…",
            false,
            p,
            ready && s.library.is_some(),
            |s, _| crate::export_settings::Editor::open(s),
        ));

    let mut panel = col().w_full().grow(1.).min_w(0.).min_h(0.).gap(14.);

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
                                p.secondary_container,
                                p.on_secondary_container,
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
                                            "Save catalogue as CSV, XML, BIB, EPUB, AZW3 or MOBI",
                                        )
                                    };
                                    tx.save_file(options, move |s: &mut State, answer, _| {
                                        if let Some(out) = s.picked(answer) {
                                            s.run("Generating catalogue…", move || {
                                                calibre_catalogue::catalog::generate(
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
                                s.tools.repair.reset();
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
                                        let saved = calibre_catalogue::backup_metadata(&root, true)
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
                                        let report = calibre_catalogue::check::library(&root)
                                            .map_err(|e| e.to_string())?;
                                        Ok(Update::LibraryCheck(report))
                                    });
                                }
                            },
                        )),
                );

            if let Some(report) = &s.tools.check_report {
                let total: usize = report.values().map(Vec::len).sum();
                let mut report_box = elevated_card(p).w_full().padding(14.).gap(6.);
                if total == 0 {
                    report_box = report_box.child(row().child(badge(
                        "No problems found in library files.",
                        p.success_container,
                        p.on_success_container,
                    )));
                } else {
                    report_box = report_box.child(section("Library check report", p));
                    for &(key, label) in calibre_catalogue::check::REPORTS {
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
                            "create-library",
                            "Create library…",
                            p,
                            ready,
                            |s, tx| s.open(tx, true),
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
                                                calibre_catalogue::recovery::clone_settings(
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
                let trash = card(p)
                    .padding(18.)
                    .gap(10.)
                    .child(heading("Library trash", 17., p))
                    .child(muted(
                        "Recently removed books and formats can be restored cleanly.",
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
                                    calibre_catalogue::restore_format(&root, id, &fmt)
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
                panel = panel.child(trash.child(items));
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
            panel = panel.child(
                card(p)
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
                                input("Column title", &s.tools.name, |s| &mut s.tools.name, p)
                                    .grow(1.),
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
                                input("Type", &s.tools.kind, |s| &mut s.tools.kind, p).w(150.),
                            ),
                    )
                    .child(muted(
                        "Supported types: text, int, float, bool, datetime, comments, rating, or series.",
                        p,
                    ))
                    .child(
                        row()
                            .gap(8.)
                            .center_y()
                            .child(chip_button(
                                "multiple-values",
                                if s.tools.multiple {
                                    "Multiple text values: On"
                                } else {
                                    "Multiple text values: Off"
                                },
                                s.tools.multiple,
                                p,
                                ready,
                                |s, _| s.tools.multiple = !s.tools.multiple,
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
        }
        Tab::VirtualLibraries => {
            let mut form = card(p)
                .padding(18.)
                .gap(12.)
                .child(heading("Virtual libraries", 17., p))
                .child(muted(
                    "Create named subsets of your library using any Calibre search expression. Active virtual libraries scope both the book list and Tag Browser.",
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
                            .child(chip_button(
                                &format!("open-vl-{name}"),
                                name,
                                active,
                                p,
                                ready,
                                move |s, _| {
                                    s.active_virtual_library = Some(apply_name.clone());
                                    s.tools_visible = false;
                                    s.page = 0;
                                    s.filter();
                                },
                            ))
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
            panel = panel.child(crate::bulk_edit::view(s, p));
        }
    }

    let content = if s.tools.tab == Tab::Repair {
        panel
    } else {
        col()
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(panel.shrink_by(0.))
    };

    row()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(16.)
        .child(sidebar)
        .child(content)
}
