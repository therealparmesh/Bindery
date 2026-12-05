//! Library-wide editing and creation of custom metadata columns.
use crate::{
    State, Update,
    ui::{button, heading, muted, section},
};
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};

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
    field: TextEdit,
    value: TextEdit,
    confirm: Option<(Vec<i64>, String, String)>,
    tab: Tab,
    removed: Vec<i64>,
    removed_formats: Vec<(i64, String)>,
    search_name: TextEdit,
    search_query: TextEdit,
    recover_folder: Option<std::path::PathBuf>,
    pub(crate) check_report: Option<calibre_catalogue::check::Report>,
}
#[derive(PartialEq)]
enum Tab {
    Library,
    Columns,
    Searches,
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
            field: TextEdit::new("publisher"),
            value: TextEdit::new(""),
            confirm: None,
            tab: Tab::Library,
            removed: vec![],
            removed_formats: vec![],
            search_name: TextEdit::new(""),
            search_query: TextEdit::new(""),
            recover_folder: None,
            check_report: None,
        }
    }
}
impl State {
    pub(crate) fn open_tools(&mut self) {
        self.tools_visible = true;
        self.bookstores.visible = false;
        self.devices.visible = false;
        self.tools.confirm = None;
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
    fn preview_bulk(&mut self) {
        let Some(lib) = &self.library else {
            return;
        };
        let field = self.tools.field.text.trim();
        if field.is_empty() {
            self.message = "Enter a metadata field.".into();
            return;
        }
        let ids = self.matches.iter().map(|&i| lib.books[i].id).collect();
        self.tools.confirm = Some((ids, field.to_string(), self.tools.value.text.clone()));
    }
    fn apply_bulk(&mut self) {
        let (Some(root), Some((ids, field, value))) = (self.root(), self.tools.confirm.take())
        else {
            return;
        };
        self.run("Updating books…", move || {
            let values = std::collections::BTreeMap::from([(field, value)]);
            let mut message = format!("Updated {} books", ids.len());
            for (n, id) in ids.into_iter().enumerate() {
                if let Err(e) = calibre_catalogue::edit(&root, id, &values, None) {
                    message = format!("Updated {n} books. Stopped at book {id}: {e}");
                    break;
                }
            }
            Ok(Update::Catalogue(crate::Library::open(&root)?, message))
        });
    }
}
fn input(label: &str, edit: &TextEdit, field: fn(&mut State) -> &mut TextEdit, t: Theme) -> El {
    col().gap(4.).child(section(label, t)).child(
        text_input(edit, type_::BODY)
            .key(format!("tools-{label}"))
            .single_line()
            .label(label.to_owned())
            .color(t.text)
            .w_full()
            .h(34.)
            .px(8.)
            .fill(t.card)
            .border(1., t.card_border)
            .on_edit(field),
    )
}
pub fn view(s: &State, t: Theme) -> El {
    let ready = !s.busy;
    let mut panel = col()
        .grow(1.)
        .min_h(0.)
        .gap(10.)
        .child(heading("Library tools", 26., t))
        .child(button(
            "export-settings",
            "Export settings…",
            t,
            ready && s.library.is_some(),
            |s, _| crate::export_settings::Editor::open(s),
        ))
        .child(button(
            "email-settings",
            "Email settings…",
            t,
            ready,
            |s, _| s.edit_account(None),
        ));
    if s.library.is_none() || s.tools.tab == Tab::Library {
        if let Some(path) = &s.tools.recover_folder {
            panel = panel.child(muted(format!("Rebuild the library at {} from its book metadata backups? The current database will be saved alongside the rebuilt copy.", path.display()), t))
                .child(row().gap(6.)
                    .child(button("confirm-rebuild", "Rebuild database", t, ready, |s, _| s.rebuild_library()))
                    .child(button("cancel-rebuild", "Cancel", t, ready, |s,_|s.tools.recover_folder=None)));
        } else {
            panel = panel.child(button(
                "choose-rebuild",
                "Recover a library from backups…",
                t,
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
            ));
        }
    }
    if s.library.is_none() {
        return panel.child(button(
            "create-library",
            "Create library…",
            t,
            ready,
            |s, tx| s.open(tx, true),
        ));
    }
    let nav = row()
        .gap(5.)
        .child(button("library-settings", "Library", t, ready, |s, _| {
            s.tools.tab = Tab::Library
        }))
        .child(button(
            "custom-columns",
            "Custom columns",
            t,
            ready,
            |s, _| s.tools.tab = Tab::Columns,
        ))
        .child(button(
            "bulk-edit",
            "Bulk metadata edit",
            t,
            ready,
            |s, _| {
                s.tools.confirm = None;
                s.tools.tab = Tab::Bulk;
            },
        ));
    panel = panel.child(nav.child(button(
        "saved-searches",
        "Saved searches",
        t,
        ready,
        |s, _| {
            s.tools.tab = Tab::Searches;
            s.tools.search_query = TextEdit::new(&s.query.text);
        },
    )));
    match s.tools.tab {
        Tab::Catalogue => {
            panel = panel
                .child(heading("Generate catalogue", 22., t))
                .child(muted(
                    format!("{} books in the current search", s.matches.len()),
                    t,
                ))
                .child(input(
                    "Catalogue title",
                    &s.tools.catalog_title,
                    |s| &mut s.tools.catalog_title,
                    t,
                ))
                .child(input(
                    "Fields (all or comma-separated names)",
                    &s.tools.catalog_fields,
                    |s| &mut s.tools.catalog_fields,
                    t,
                ))
                .child(input(
                    "Sort by (id, title_sort, author_sort, rating, size or timestamp)",
                    &s.tools.catalog_sort,
                    |s| &mut s.tools.catalog_sort,
                    t,
                ))
                .child(button(
                    "save-catalogue",
                    "Save catalogue…",
                    t,
                    ready && !s.matches.is_empty(),
                    |s, tx| {
                        let Some(lib) = &s.library else { return };
                        let root = lib.root.clone();
                        let ids: Vec<_> = s.matches.iter().map(|&i| lib.books[i].id).collect();
                        let title = s.tools.catalog_title.text.clone();
                        let fields = s.tools.catalog_fields.text.clone();
                        let sort = s.tools.catalog_sort.text.clone();
                        let options = rune::FileDialogOptions {
                            file_name: Some("Catalogue.csv".to_owned()),
                            ..crate::dialog("Save catalogue as CSV, XML, BIB, EPUB, AZW3 or MOBI")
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
                    "Back to library tools",
                    t,
                    ready,
                    |s, _| s.tools.tab = Tab::Library,
                ));
        }
        Tab::Repair => {
            panel = panel.child(repair_ui::view(s, t));
        }
        Tab::Library => {
            panel = panel.child(button(
                "catalogue",
                "Generate catalogue…",
                t,
                ready && s.library.is_some(),
                |s, _| s.tools.tab = Tab::Catalogue,
            ));
            panel = panel.child(button(
                "edition-repair",
                "Repair ebook metadata…",
                t,
                ready,
                |s, _| {
                    s.tools.repair.reset();
                    s.tools.tab = Tab::Repair;
                },
            ));
            panel = panel
                .child(button(
                    "create-library",
                    "Create library…",
                    t,
                    ready,
                    |s, tx| s.open(tx, true),
                ))
                .child(button(
                    "clone-settings",
                    "Copy settings to a new library…",
                    t,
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
                                        calibre_catalogue::recovery::clone_settings(&root, &target)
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
                ));
            panel = panel.child(button(
                "backup-library-metadata",
                "Back up all book metadata",
                t,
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
            ));
            panel = panel.child(button(
                "check-library-files",
                "Check library files",
                t,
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
            ));
            if let Some(report) = &s.tools.check_report {
                let total: usize = report.values().map(Vec::len).sum();
                if total == 0 {
                    panel = panel.child(muted("No problems found in library files.", t));
                } else {
                    panel = panel.child(section("Library check report", t));
                    for &(key, label) in calibre_catalogue::check::REPORTS {
                        if let Some(items) = report.get(key)
                            && !items.is_empty()
                        {
                            panel = panel.child(muted(format!("{label} ({})", items.len()), t));
                            for (name, path) in items.iter().take(12) {
                                panel = panel.child(muted(format!("  {name}: {path}"), t));
                            }
                            if items.len() > 12 {
                                panel = panel
                                    .child(muted(format!("  … and {} more", items.len() - 12), t));
                            }
                        }
                    }
                }
                panel = panel.child(button(
                    "dismiss-library-check",
                    "Dismiss report",
                    t,
                    ready,
                    |s, _| s.tools.check_report = None,
                ));
            }
            for (id, fmt) in &s.tools.removed_formats {
                let id = *id;
                let fmt = fmt.clone();
                panel = panel.child(button(
                    &format!("restore-format-{id}-{fmt}"),
                    &format!("Restore {fmt} for book {id}"),
                    t,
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
                panel = panel.child(button(
                    &format!("restore-{id}"),
                    &format!("Restore book {id}"),
                    t,
                    ready,
                    move |s, _| s.restore_removed(id),
                ));
            }
        }
        Tab::Searches => {
            panel = panel
                .child(input(
                    "Search name",
                    &s.tools.search_name,
                    |s| &mut s.tools.search_name,
                    t,
                ))
                .child(input(
                    "Search expression",
                    &s.tools.search_query,
                    |s| &mut s.tools.search_query,
                    t,
                ))
                .child(button(
                    "save-search",
                    "Save search",
                    t,
                    ready
                        && !s.tools.search_name.text.trim().is_empty()
                        && !s.tools.search_query.text.trim().is_empty(),
                    |s, _| s.save_search(false),
                ));
            if let Some(lib) = &s.library {
                if lib
                    .saved_searches
                    .contains_key(s.tools.search_name.text.trim())
                {
                    panel = panel.child(button(
                        "delete-search",
                        "Remove saved search",
                        t,
                        ready,
                        |s, _| s.save_search(true),
                    ));
                }
                for (name, query) in &lib.saved_searches {
                    let (label, value) = (name.clone(), query.clone());
                    let apply = query.clone();
                    panel = panel.child(
                        row()
                            .gap(6.)
                            .child(button(
                                &format!("open-search-{name}"),
                                name,
                                t,
                                ready,
                                move |s, _| {
                                    s.query = TextEdit::new(&apply);
                                    s.tools_visible = false;
                                    s.page = 0;
                                    s.filter();
                                },
                            ))
                            .child(button(
                                &format!("edit-search-{name}"),
                                "Edit",
                                t,
                                ready,
                                move |s, _| {
                                    s.tools.search_name = TextEdit::new(&label);
                                    s.tools.search_query = TextEdit::new(&value);
                                },
                            )),
                    );
                }
            }
        }
        Tab::Columns => {
            panel = panel
                .child(input(
                    "Column title",
                    &s.tools.name,
                    |s| &mut s.tools.name,
                    t,
                ))
                .child(input(
                    "Lookup name (lowercase)",
                    &s.tools.label,
                    |s| &mut s.tools.label,
                    t,
                ))
                .child(input("Type", &s.tools.kind, |s| &mut s.tools.kind, t))
                .child(muted(
                    "Choose text, int, float, bool, datetime, comments, rating or series.",
                    t,
                ))
                .child(button(
                    "multiple-values",
                    if s.tools.multiple {
                        "Multiple values enabled"
                    } else {
                        "Allow multiple text values"
                    },
                    t,
                    ready,
                    |s, _| s.tools.multiple = !s.tools.multiple,
                ))
                .child(button(
                    "save-column",
                    "Create column",
                    t,
                    ready && !s.tools.name.text.is_empty() && !s.tools.label.text.is_empty(),
                    |s, _| s.create_column(),
                ));
        }
        Tab::Bulk => {
            if let Some((ids, field, value)) = &s.tools.confirm {
                panel = panel
                    .child(muted(
                        format!("Set {field} to “{value}” for {} books?", ids.len()),
                        t,
                    ))
                    .child(button(
                        "apply-bulk",
                        "Apply to these books",
                        t,
                        ready,
                        |s, _| s.apply_bulk(),
                    ))
                    .child(button("cancel-bulk", "Cancel", t, ready, |s, _| {
                        s.tools.confirm = None
                    }));
            } else {
                let scope = if s.query.text.is_empty() {
                    "Entire library".to_owned()
                } else {
                    format!("Library search “{}”", s.query.text)
                };
                panel = panel
                    .child(muted(format!("{scope} · {} books", s.matches.len()), t))
                    .child(input("Field", &s.tools.field, |s| &mut s.tools.field, t))
                    .child(muted(
                        "Use publisher, series, tags, rating, languages or a custom #lookup name.",
                        t,
                    ))
                    .child(input(
                        "New value",
                        &s.tools.value,
                        |s| &mut s.tools.value,
                        t,
                    ))
                    .child(button(
                        "review-bulk",
                        "Review changes",
                        t,
                        ready && !s.matches.is_empty(),
                        |s, _| s.preview_bulk(),
                    ));
            }
        }
    }
    if s.tools.tab == Tab::Repair {
        panel
    } else {
        panel.scroll(ScrollSpec {
            stick_bottom: false,
        })
    }
}
