//! Desktop annotations browser, editor, importer, and exporter across all formats.

use crate::{
    State, Update, dialog,
    theme::{self, Palette},
    theme::{
        BadgeTone, badge, button, card, danger_button, filled_button, heading, headline, muted,
        segmented_control, text_field, title_sm, tonal_button,
    },
};
use bindery_catalogue::annotations::{Annotation, NewAnnotation};
use rune::{El, TextEdit, Tx, col, row};
use rune_kit::{Field, Toolbar};
use std::path::{Path, PathBuf};

pub(crate) struct Pane {
    book_id: Option<i64>,
    scope_all: bool,
    query: TextEdit,
    stemming: bool,
    type_filter: usize,
    pub(crate) items: Vec<Annotation>,
    new_type: usize,
    new_color: usize,
    new_format_idx: usize,
    new_text: TextEdit,
    new_location: TextEdit,
    new_note: TextEdit,
    pub(crate) editing: Option<(i64, TextEdit)>,
    pub(crate) confirm_delete: Option<i64>,
    pub(crate) add_open: bool,
    pub(crate) dirty: bool,
}

const TYPE_FILTERS: [&str; 4] = ["All", "Highlights", "Bookmarks", "Notes"];
const TYPE_FILTER_KEYS: [Option<&str>; 4] =
    [None, Some("highlight"), Some("bookmark"), Some("note")];
const NEW_TYPES: [&str; 3] = ["Highlight", "Bookmark", "Note"];
const NEW_TYPE_KEYS: [&str; 3] = ["highlight", "bookmark", "note"];
const COLORS: [&str; 4] = ["Yellow", "Green", "Blue", "Pink"];
const COLOR_KEYS: [&str; 4] = ["yellow", "green", "blue", "pink"];

#[derive(Clone)]
struct ReloadFilter {
    book_id: Option<i64>,
    query: String,
    stemming: bool,
    type_filter: Option<String>,
}

impl Pane {
    pub(crate) fn new(book_id: Option<i64>) -> Self {
        Self {
            book_id,
            scope_all: book_id.is_none(),
            query: TextEdit::new(""),
            stemming: true,
            type_filter: 0,
            items: Vec::new(),
            new_type: 0,
            new_color: 0,
            new_format_idx: 0,
            new_text: TextEdit::new(""),
            new_location: TextEdit::new(""),
            new_note: TextEdit::new(""),
            editing: None,
            confirm_delete: None,
            add_open: false,
            dirty: false,
        }
    }

    fn reload_filter(&self) -> ReloadFilter {
        ReloadFilter {
            book_id: if self.scope_all { None } else { self.book_id },
            query: self.query.text.trim().to_owned(),
            stemming: self.stemming,
            type_filter: TYPE_FILTER_KEYS[self.type_filter].map(str::to_owned),
        }
    }
}

const MAX_SHOWN_ANNOTATIONS: usize = 500;

fn matches_type_filter(ann: &Annotation, filter: &str) -> bool {
    match filter {
        "highlight" => {
            ann.annot_type.eq_ignore_ascii_case("highlight")
                || ann.annot_type.eq_ignore_ascii_case("underline")
        }
        "note" => ann.annot_type.eq_ignore_ascii_case("note") || !ann.notes.trim().is_empty(),
        other => ann.annot_type.eq_ignore_ascii_case(other),
    }
}

fn can_submit_new_annotation(pane: &Pane) -> bool {
    if NEW_TYPE_KEYS[pane.new_type] == "bookmark" {
        !pane.new_text.text.trim().is_empty()
    } else {
        !pane.new_text.text.trim().is_empty() || !pane.new_note.text.trim().is_empty()
    }
}

fn load_annotations(
    root: &Path,
    filter: &ReloadFilter,
    limit: Option<usize>,
) -> crate::actions::Result<Vec<Annotation>> {
    let mut items = if filter.query.is_empty() {
        let sql_type = filter.type_filter.as_deref().filter(|t| *t == "bookmark");
        let mut found = bindery_catalogue::annotations::list(root, filter.book_id, None, sql_type)
            .map_err(|e| e.to_string())?;
        if let Some(tf) = filter.type_filter.as_deref() {
            found.retain(|a| matches_type_filter(a, tf));
        }
        found
    } else {
        let mut found = bindery_catalogue::annotations::search(
            root,
            &filter.query,
            filter.stemming,
            filter.book_id,
        )
        .map_err(|e| e.to_string())?;
        if let Some(tf) = filter.type_filter.as_deref() {
            found.retain(|a| matches_type_filter(a, tf));
        }
        found
    };
    if let Some(max) = limit {
        items.truncate(max);
    }
    Ok(items)
}

fn export_annotations_to_file(
    root: &Path,
    filter: &ReloadFilter,
    kind: &str,
    dest: &Path,
) -> crate::actions::Result<PathBuf> {
    let dest = crate::actions::export_destination(Some(root), dest)?;
    let items = load_annotations(root, filter, None)?;
    let text = match kind {
        "md" => bindery_catalogue::annotations::export_markdown_for_items(
            filter.book_id.is_some(),
            &items,
        ),
        "w3c" => {
            let bid = filter
                .book_id
                .ok_or("Select a specific book to export Web Annotations.")?;
            bindery_catalogue::annotations::export_w3c_json_for_items(bid, &items)
                .map_err(|e| e.to_string())?
        }
        _ => bindery_catalogue::annotations::export_calibre_json_for_items(&items)
            .map_err(|e| e.to_string())?,
    };
    bindery_catalogue::data_files::save_to(&mut text.as_bytes(), &dest, true)
        .map_err(|e| e.to_string())?;
    Ok(dest)
}

pub(crate) fn import_status_level(imported: usize) -> theme::StatusLevel {
    if imported == 0 {
        theme::StatusLevel::Info
    } else {
        theme::StatusLevel::Success
    }
}

impl State {
    pub(crate) fn open_annotations(&mut self, book_id: Option<i64>) {
        self.annotations = Some(Pane::new(book_id));
        self.clear_message();
        self.refresh_annotations();
    }

    fn refresh_annotations(&mut self) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter();
        self.run("Loading annotations…", move || {
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            Ok(Update::Annotations(root, items, None, false))
        });
    }

    pub(crate) fn annotations_loaded(
        &mut self,
        root: &Path,
        items: Vec<Annotation>,
        notice: Option<(String, theme::StatusLevel)>,
        clear_draft: bool,
    ) {
        if self.root().as_deref() != Some(root) {
            return;
        }
        if let Some(pane) = self.annotations.as_mut() {
            pane.items = items;
            pane.editing = None;
            pane.confirm_delete = None;
            if clear_draft {
                pane.new_text = TextEdit::new("");
                pane.new_location = TextEdit::new("");
                pane.new_note = TextEdit::new("");
                pane.add_open = false;
            }
            if notice
                .as_ref()
                .is_some_and(|(_, level)| *level == theme::StatusLevel::Success)
            {
                pane.dirty = true;
            }
        }
        if let Some((msg, level)) = notice {
            self.set_status(msg, level);
        } else {
            self.clear_message();
        }
    }

    fn close_annotations(&mut self) {
        let dirty = self.annotations.take().is_some_and(|a| a.dirty);
        if dirty {
            self.refresh();
        }
    }

    fn annotation_text_mut(&mut self, pick: fn(&mut Pane) -> &mut TextEdit) -> &mut TextEdit {
        if let Some(a) = self.annotations.as_mut() {
            pick(a)
        } else {
            &mut self.scratch_edit
        }
    }

    fn add_annotation_entry(&mut self) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let Some(book_id) = pane.book_id.or(self.selected) else {
            self.set_error("Select a book in the library to add an annotation.");
            return;
        };
        let format = self
            .library
            .as_ref()
            .and_then(|lib| lib.books.iter().find(|b| b.id == book_id))
            .and_then(|b| {
                let idx = pane.new_format_idx.min(b.formats.len().saturating_sub(1));
                b.formats.get(idx)
            })
            .map(|f| f.name.to_ascii_uppercase())
            .unwrap_or_else(|| "ALL".to_owned());
        let annot_type = NEW_TYPE_KEYS[pane.new_type].to_owned();
        let color = COLOR_KEYS[pane.new_color].to_owned();
        let raw_text = pane.new_text.text.trim().to_owned();
        let notes = pane.new_note.text.trim().to_owned();
        let location = pane.new_location.text.trim().to_owned();
        if annot_type == "bookmark" && raw_text.is_empty() {
            self.set_error("Enter a bookmark title.");
            return;
        }
        if raw_text.is_empty() && notes.is_empty() {
            self.set_error("Enter highlighted text or a note.");
            return;
        }
        let (title, highlighted_text) = if annot_type == "bookmark" {
            (raw_text, String::new())
        } else {
            (String::new(), raw_text)
        };
        let filter = pane.reload_filter();
        let req = NewAnnotation {
            book_id,
            format,
            annot_type,
            highlighted_text,
            notes,
            title,
            color,
            location,
            ..Default::default()
        };
        self.run("Saving annotation…", move || {
            bindery_catalogue::annotations::add(&root, &req).map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            Ok(Update::Annotations(
                root,
                items,
                Some(("Saved annotation.".into(), theme::StatusLevel::Success)),
                true,
            ))
        });
    }

    fn save_annotation_edit(&mut self, id: i64) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let Some((edit_id, ref te)) = pane.editing else {
            return;
        };
        if edit_id != id {
            return;
        }
        let notes = te.text.trim().to_owned();
        let filter = pane.reload_filter();
        self.run("Updating annotation note…", move || {
            bindery_catalogue::annotations::update_note(&root, id, &notes, None)
                .map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            Ok(Update::Annotations(
                root,
                items,
                Some((
                    "Updated annotation note.".into(),
                    theme::StatusLevel::Success,
                )),
                false,
            ))
        });
    }

    fn delete_annotation_entry(&mut self, id: i64) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter();
        self.run("Deleting annotation…", move || {
            bindery_catalogue::annotations::delete(&root, id).map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            Ok(Update::Annotations(
                root,
                items,
                Some(("Deleted annotation.".into(), theme::StatusLevel::Success)),
                false,
            ))
        });
    }

    fn import_embedded_annotations(&mut self, book_id: i64) {
        let (Some(root), Some(filter)) = (
            self.root(),
            self.annotations.as_ref().map(Pane::reload_filter),
        ) else {
            return;
        };
        self.run("Scanning attached files…", move || {
            let n = bindery_catalogue::annotations::import_book_embedded(&root, book_id)
                .map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            let level = import_status_level(n);
            Ok(Update::Annotations(
                root,
                items,
                Some((
                    format!(
                        "Imported {}.",
                        theme::plural(n, "annotation", "annotations")
                    ),
                    level,
                )),
                false,
            ))
        });
    }

    fn import_annotations_file(&mut self, tx: &mut Tx) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let book_id = if pane.scope_all { None } else { pane.book_id };
        let default_fmt = book_id
            .and_then(|bid| {
                self.library
                    .as_ref()
                    .and_then(|lib| lib.books.iter().find(|b| b.id == bid))
                    .and_then(|b| b.formats.first())
                    .map(|f| f.name.to_ascii_uppercase())
            })
            .unwrap_or_else(|| "EPUB".to_owned());
        let opts = dialog("Import annotations from file").filter(
            "Annotations",
            &[
                "pdf",
                "epub",
                "epub3",
                "kepub",
                "txt",
                "lua",
                "json",
                "calibre-annotations",
            ],
        );
        tx.open_file(opts, move |s: &mut State, answer, _| {
            if s.busy || s.root().as_deref() != Some(root.as_path()) {
                return;
            }
            let Some(pane) = s.annotations.as_ref() else {
                return;
            };
            let filter = pane.reload_filter();
            let Some(path) = s.picked(answer) else {
                return;
            };
            let root = root.clone();
            let default_fmt = default_fmt.clone();
            s.run("Importing annotations…", move || {
                let (n, unmatched) = bindery_catalogue::annotations::import_from_file_scoped(
                    &root,
                    book_id,
                    &default_fmt,
                    &path,
                )
                .map_err(|e| e.to_string())?;
                let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
                let level = import_status_level(n);
                let msg = if unmatched > 0 {
                    format!(
                        "Imported {} ({}).",
                        theme::plural(n, "annotation", "annotations"),
                        theme::plural(unmatched, "unmatched entry", "unmatched entries")
                    )
                } else {
                    format!(
                        "Imported {}.",
                        theme::plural(n, "annotation", "annotations")
                    )
                };
                Ok(Update::Annotations(root, items, Some((msg, level)), false))
            });
        });
    }

    fn import_annotations_from_reader(&mut self, device_root: PathBuf) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter();
        self.run("Importing annotations from reader…", move || {
            let (imported, unmatched) =
                bindery_devices::annotations::import_from_mounted(&device_root, &root)
                    .map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter, Some(MAX_SHOWN_ANNOTATIONS))?;
            let msg = if unmatched > 0 {
                format!(
                    "Imported {} from reader ({}).",
                    theme::plural(imported, "annotation", "annotations"),
                    theme::plural(unmatched, "unmatched title", "unmatched titles")
                )
            } else {
                format!(
                    "Imported {} from reader.",
                    theme::plural(imported, "annotation", "annotations")
                )
            };
            let level = import_status_level(imported);
            Ok(Update::ReaderAnnotations(
                bindery_catalogue::library::Library::open(&root)?,
                items,
                msg,
                level,
            ))
        });
    }

    fn export_annotations_as(&mut self, kind: &'static str, tx: &mut Tx) {
        let (Some(root), Some(_)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let (title, default_name, ext) = match kind {
            "md" => ("Export annotations as Markdown", "annotations.md", "md"),
            "w3c" => ("Export Web Annotations", "annotations.jsonld", "jsonld"),
            _ => (
                "Export Calibre annotation backup",
                "annotations.calibre-annotations",
                "calibre-annotations",
            ),
        };
        let mut opts = dialog(title).filter("Annotations", &[ext]);
        opts.file_name = Some(default_name.to_owned());
        tx.save_file(opts, move |s: &mut State, answer, _| {
            if s.busy || s.root().as_deref() != Some(root.as_path()) {
                return;
            }
            let Some(pane) = s.annotations.as_ref() else {
                return;
            };
            let filter = pane.reload_filter();
            let Some(dest) = s.picked(answer) else {
                return;
            };
            let root = root.clone();
            s.run("Exporting annotations…", move || {
                let dest = export_annotations_to_file(&root, &filter, kind, &dest)?;
                Ok(Update::Notice(
                    format!("Exported annotations to {}.", dest.display()),
                    theme::StatusLevel::Success,
                ))
            });
        });
    }
}

fn annotations_controls_card(
    s: &State,
    pane: &Pane,
    active_book: Option<&crate::Book>,
    p: Palette,
) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let mut controls = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(
            theme::search_input_control(
                &pane.query,
                "Search annotations",
                "Search highlights, notes, and bookmarks…",
                p,
                ready,
                |s: &mut State| s.annotation_text_mut(|a| &mut a.query),
                |s: &mut State, _| {
                    if let Some(a) = s.annotations.as_mut() {
                        a.query.replace_text("");
                    }
                    s.refresh_annotations();
                },
            )
            .on_submit(|s: &mut State, _| s.refresh_annotations())
            .build(kit)
            .key("ann-search")
            .grow(1.)
            .min_w(220.),
        )
        .child(theme::switch_control(
            "ann-stem",
            "Match word variations",
            pane.stemming,
            p,
            ready,
            |s| {
                if let Some(a) = s.annotations.as_mut() {
                    a.stemming = !a.stemming;
                }
                s.refresh_annotations();
            },
        ))
        .child(tonal_button("ann-go", "Search", p, ready, |s, _| {
            s.refresh_annotations()
        }));

    if pane.book_id.is_some() {
        controls = controls.child(segmented_control(
            "ann-scope",
            "Scope",
            &["This book", "All books"],
            usize::from(pane.scope_all),
            p,
            ready,
            |s, idx, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.scope_all = idx == 1;
                }
                s.refresh_annotations();
            },
        ));
    }

    let scan_book_id = active_book
        .filter(|b| {
            b.formats
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case("pdf") || bindery_formats::is_epub(&f.name))
        })
        .map(|b| b.id);
    let library = s.root();
    let has_book = active_book.is_some();
    let reader_folder = s.devices.folder.clone();
    let can_import = has_book || pane.scope_all || reader_folder.is_some();
    let can_import_file = has_book || pane.scope_all;
    let can_export = !pane.items.is_empty();
    let can_export_w3c = can_export && !pane.scope_all && pane.book_id.is_some();

    let mut io_row = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(segmented_control(
            "ann-type-filter",
            "Filter by type",
            &TYPE_FILTERS,
            pane.type_filter,
            p,
            ready,
            |s, idx, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.type_filter = idx;
                }
                s.refresh_annotations();
            },
        ))
        .child(rune::el().grow(1.));

    if has_book {
        io_row = io_row.child(tonal_button(
            "ann-add-toggle",
            if pane.add_open {
                "Close form"
            } else {
                "Add annotation"
            },
            p,
            ready,
            |s, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.add_open = !a.add_open;
                }
            },
        ));
    }

    io_row = io_row
        .child(button(
            "ann-import-menu",
            "Import…",
            p,
            ready && can_import,
            move |_, tx| {
                let mut menu = rune::PopupMenu::new().item(
                    rune::PopupItem::new("file", "Import from file…").enabled(can_import_file),
                );
                if scan_book_id.is_some() {
                    menu = menu.item(rune::PopupItem::new("embedded", "Scan attached files"));
                }
                if reader_folder.is_some() {
                    menu = menu.item(rune::PopupItem::new(
                        "reader",
                        "Import from connected reader",
                    ));
                }
                let library = library.clone();
                tx.popup_menu(menu, "ann-import-menu", move |s: &mut State, picked, tx| {
                    if s.busy || s.root() != library {
                        return;
                    }
                    match picked {
                        Some("file") => s.import_annotations_file(tx),
                        Some("embedded") => {
                            if let Some(bid) = scan_book_id {
                                s.import_embedded_annotations(bid);
                            }
                        }
                        Some("reader") => {
                            if let Some(dir) = s.devices.folder.clone() {
                                s.import_annotations_from_reader(dir);
                            }
                        }
                        _ => {}
                    }
                });
            },
        ))
        .child(button(
            "ann-export-menu",
            "Export…",
            p,
            ready && can_export,
            move |_, tx| {
                let menu = rune::PopupMenu::new()
                    .item(rune::PopupItem::new("md", "Markdown (.md)"))
                    .item(rune::PopupItem::new("calibre", "Calibre backup"))
                    .item(
                        rune::PopupItem::new("w3c", "Web Annotations (.jsonld)")
                            .enabled(can_export_w3c),
                    );
                tx.popup_menu(menu, "ann-export-menu", |s: &mut State, picked, tx| {
                    if s.busy {
                        return;
                    }
                    match picked {
                        Some("md") => s.export_annotations_as("md", tx),
                        Some("calibre") => s.export_annotations_as("calibre", tx),
                        Some("w3c") => s.export_annotations_as("w3c", tx),
                        _ => {}
                    }
                });
            },
        ));

    card(p).child(controls).child(io_row)
}

fn add_annotation_card(pane: &Pane, book: &crate::Book, ready: bool, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let mut meta_row = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(segmented_control(
            "ann-new-type",
            "Annotation type",
            &NEW_TYPES,
            pane.new_type,
            p,
            ready,
            |s, idx, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.new_type = idx;
                }
            },
        ))
        .child(segmented_control(
            "ann-new-color",
            "Highlight color",
            &COLORS,
            pane.new_color,
            p,
            ready,
            |s, idx, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.new_color = idx;
                }
            },
        ));
    if !book.formats.is_empty() {
        let fmt_labels: Vec<&str> = book.formats.iter().map(|f| f.name.as_str()).collect();
        let sel_idx = pane.new_format_idx.min(fmt_labels.len().saturating_sub(1));
        meta_row = meta_row.child(segmented_control(
            "ann-new-format",
            "Format",
            &fmt_labels,
            sel_idx,
            p,
            ready,
            |s, idx, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.new_format_idx = idx;
                }
            },
        ));
    }
    card(p)
        .key("ann-add-card")
        .child(
            heading(format!("Add annotation to “{}”", book.title), 16., p)
                .wrap()
                .min_w(0.)
                .wrap_anywhere(),
        )
        .child(meta_row)
        .child({
            let text_label = if pane.new_type == 1 {
                "Bookmark title"
            } else {
                "Highlighted passage"
            };
            let text_placeholder = if pane.new_type == 1 {
                "Bookmark title…"
            } else {
                "Highlighted passage or quote…"
            };
            row()
                .w_full()
                .gap(8.)
                .child(
                    Field::new()
                        .label(text_label)
                        .control(text_field(
                            &pane.new_text,
                            "ann-new-text",
                            text_label,
                            text_placeholder,
                            p,
                            ready,
                            |s: &mut State| s.annotation_text_mut(|a| &mut a.new_text),
                        ))
                        .build(kit)
                        .grow(2.)
                        .min_w(0.),
                )
                .child(
                    Field::new()
                        .label("Location")
                        .control(text_field(
                            &pane.new_location,
                            "ann-new-location",
                            "Location / chapter / page",
                            "Page, chapter, or location…",
                            p,
                            ready,
                            |s: &mut State| s.annotation_text_mut(|a| &mut a.new_location),
                        ))
                        .build(kit)
                        .grow(1.)
                        .min_w(0.),
                )
        })
        .child(
            Field::new()
                .label("Note")
                .control(crate::theme::prose_field(
                    &pane.new_note,
                    "ann-new-note",
                    "Annotation note",
                    p,
                    ready,
                    |s: &mut State| s.annotation_text_mut(|a| &mut a.new_note),
                ))
                .build(kit),
        )
        .child(
            row()
                .gap(8.)
                .child(button("ann-add-cancel", "Cancel", p, ready, |s, _| {
                    if let Some(a) = s.annotations.as_mut() {
                        a.add_open = false;
                    }
                }))
                .child(filled_button(
                    "ann-add-submit",
                    "Save annotation",
                    p,
                    ready && can_submit_new_annotation(pane),
                    |s, _| s.add_annotation_entry(),
                )),
        )
}

fn display_annot_type(raw: &str) -> &str {
    match raw.to_ascii_lowercase().as_str() {
        "highlight" => "Highlight",
        "bookmark" => "Bookmark",
        "note" => "Note",
        "underline" => "Underline",
        _ => raw,
    }
}

fn annotation_item_card(pane: &Pane, ann: &Annotation, ready: bool, p: Palette) -> El {
    let id = ann.id;
    let mut item_card = card(p).key(format!("ann-item-{id}")).gap(8.);
    let hdr = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(
            title_sm(ann.book_title.clone(), p)
                .grow(1.)
                .min_w(0.)
                .truncate(),
        )
        .child(badge(&ann.format, BadgeTone::Primary, p))
        .child(badge(
            display_annot_type(&ann.annot_type),
            BadgeTone::Neutral,
            p,
        ));
    item_card = item_card.child(hdr);
    if !ann.location.is_empty() {
        item_card = item_card.child(
            muted(&ann.location, p)
                .key(format!("ann-location-{id}"))
                .w_full()
                .min_w(0.)
                .truncate()
                .help(&ann.location),
        );
    }

    let quote = if !ann.highlighted_text.is_empty() {
        &ann.highlighted_text
    } else {
        &ann.title
    };
    if !quote.is_empty() {
        item_card = item_card.child(
            col()
                .key(format!("ann-quote-{id}"))
                .w_full()
                .px(12.)
                .py(8.)
                .radius(10.)
                .fill(p.surface_container_high)
                .child(muted(format!("“{quote}”"), p).min_w(0.).wrap_anywhere()),
        );
    }

    if let Some((edit_id, ref edit_te)) = pane.editing
        && edit_id == id
    {
        let kit = theme::kit_ref(p);
        let note_area = theme::prose_field(
            edit_te,
            format!("ann-edit-note-{id}"),
            "Edit note",
            p,
            ready,
            |s: &mut State| {
                if let Some(a) = s.annotations.as_mut()
                    && let Some((_, te)) = a.editing.as_mut()
                {
                    te
                } else {
                    &mut s.scratch_edit
                }
            },
        );
        item_card
            .child(
                Field::new()
                    .label("Note")
                    .control(note_area)
                    .build(kit)
                    .key(format!("ann-edit-field-{id}")),
            )
            .child(
                row()
                    .key(format!("ann-edit-actions-{id}"))
                    .gap(8.)
                    .child(button(
                        &format!("ann-edit-cancel-{id}"),
                        "Cancel",
                        p,
                        ready,
                        |s, _| {
                            if let Some(a) = s.annotations.as_mut() {
                                a.editing = None;
                            }
                        },
                    ))
                    .child(filled_button(
                        &format!("ann-edit-save-{id}"),
                        "Save note",
                        p,
                        ready,
                        move |s, _| s.save_annotation_edit(id),
                    )),
            )
    } else {
        if !ann.notes.is_empty() {
            item_card = item_card.child(
                muted(&ann.notes, p)
                    .min_w(0.)
                    .wrap_anywhere()
                    .key(format!("ann-notes-{id}")),
            );
        }
        let existing_note = ann.notes.clone();
        let confirming = pane.confirm_delete == Some(id);
        let mut actions = row().key(format!("ann-actions-{id}")).gap(8.).child(button(
            &format!("ann-edit-{id}"),
            "Edit note",
            p,
            ready,
            move |s, _| {
                if let Some(a) = s.annotations.as_mut() {
                    a.editing = Some((id, TextEdit::new(&existing_note)));
                    a.confirm_delete = None;
                }
            },
        ));
        if confirming {
            item_card = item_card.child(
                theme::confirmation(
                    "Delete this annotation?".into(),
                    button(
                        &format!("ann-del-cancel-{id}"),
                        "Cancel",
                        p,
                        ready,
                        |s, _| {
                            if let Some(a) = s.annotations.as_mut() {
                                a.confirm_delete = None;
                            }
                        },
                    ),
                    danger_button(
                        &format!("ann-del-confirm-{id}"),
                        "Delete",
                        p,
                        ready,
                        true,
                        move |s, _| s.delete_annotation_entry(id),
                    ),
                    p,
                )
                .key(format!("ann-del-box-{id}")),
            );
            item_card.child(actions)
        } else {
            actions = actions.child(danger_button(
                &format!("ann-del-{id}"),
                "Delete…",
                p,
                ready,
                false,
                move |s, _| {
                    if let Some(a) = s.annotations.as_mut() {
                        a.confirm_delete = Some(id);
                    }
                },
            ));
            item_card.child(actions)
        }
    }
}

pub(crate) fn view(s: &State, pane: &Pane, insets: rune::ChromeInsets, p: Palette) -> El {
    let ready = !s.busy;
    let active_book = pane.book_id.or(s.selected).and_then(|id| {
        s.library
            .as_ref()
            .and_then(|lib| lib.books.iter().find(|b| b.id == id))
    });
    let mut title_bar = row()
        .min_w(0.)
        .shrink()
        .center_y()
        .gap(8.)
        .child(headline("Annotations", p));
    if !pane.scope_all
        && let Some(b) = active_book
    {
        title_bar = title_bar.child(muted(&b.title, p).truncate().shrink().min_w(0.));
    }

    let bar = Toolbar::new().leading(title_bar).trailing(button(
        "annotations-close",
        "Back to library",
        p,
        ready,
        |s, _| s.close_annotations(),
    ));

    let mut content = col()
        .shrink_by(0.)
        .gap(12.)
        .child(annotations_controls_card(s, pane, active_book, p));

    if pane.add_open
        && let Some(book) = active_book
    {
        content = content.child(add_annotation_card(pane, book, ready, p));
    }

    let mut list = col().key("ann-list").w_full().gap(8.).shrink_by(0.);
    if pane.items.is_empty() {
        let filtered = !pane.query.text.trim().is_empty() || pane.type_filter != 0;
        let mut empty_card = card(p)
            .key("ann-empty")
            .center()
            .py(32.)
            .px(20.)
            .gap(8.)
            .child(title_sm(
                if filtered {
                    "No matching annotations"
                } else {
                    "No annotations yet"
                },
                p,
            ))
            .child(
                muted(
                    if filtered {
                        "Try a broader search or clear the type filter."
                    } else {
                        "Add a highlight, bookmark, or note, or import them from a file, PDF, or connected e-reader."
                    },
                    p,
                )
                .align(rune::Align::Center),
            );
        if filtered {
            empty_card = empty_card.child(row().pt(4.).child(tonal_button(
                "ann-clear-filters",
                "Clear filters",
                p,
                ready,
                |s, _| {
                    if let Some(a) = s.annotations.as_mut() {
                        a.query.replace_text("");
                        a.type_filter = 0;
                    }
                    s.refresh_annotations();
                },
            )));
        }
        list = list.child(empty_card);
    } else {
        for ann in &pane.items {
            list = list.child(annotation_item_card(pane, ann, ready, p));
        }
        if pane.items.len() >= MAX_SHOWN_ANNOTATIONS {
            list = list.child(
                muted(
                    format!("Showing the first {MAX_SHOWN_ANNOTATIONS} annotations. Refine your search to see others."),
                    p,
                )
                .key("ann-truncated-note"),
            );
        }
    }

    let mut root = col()
        .key("annotations-pane")
        .w_full()
        .h_full()
        .fill(p.surface)
        .on_escape(|s: &mut State, _| {
            if s.busy {
                return;
            }
            if let Some(a) = s.annotations.as_mut() {
                if a.editing.is_some() {
                    a.editing = None;
                    return;
                }
                if a.confirm_delete.is_some() {
                    a.confirm_delete = None;
                    return;
                }
                if a.add_open {
                    a.add_open = false;
                    return;
                }
            }
            s.close_annotations();
        })
        .child(theme::top_bar_toolbar(bar, insets, p))
        .child(crate::theme::scroll_page(
            "ann-scroll",
            content.child(list),
            960.,
            p,
        ));
    if let Some(footer) = crate::ui::status_banner_footer(s, "annotations-status", 20., p) {
        root = root.child(footer);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_annotation_export_does_not_truncate_past_500_items() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let f1 = dir.path().join("book1.txt");
        let f2 = dir.path().join("book2.txt");
        std::fs::write(&f1, "Book one").unwrap();
        std::fs::write(&f2, "Book two").unwrap();
        let id1 = bindery_catalogue::add(
            &lib,
            &f1,
            &bindery_catalogue::Import {
                title: "First Book".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let id2 = bindery_catalogue::add(
            &lib,
            &f2,
            &bindery_catalogue::Import {
                title: "Second Book".into(),
                authors: vec!["Grace".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let mut batch = Vec::with_capacity(530);
        for i in 0..520 {
            batch.push(NewAnnotation {
                book_id: id1,
                format: "TXT".into(),
                annot_type: "highlight".into(),
                highlighted_text: format!("Highlight token_{i:04}"),
                notes: if i % 2 == 0 {
                    format!("Note {i}")
                } else {
                    String::new()
                },
                ..Default::default()
            });
        }
        for i in 0..10 {
            batch.push(NewAnnotation {
                book_id: id2,
                format: "TXT".into(),
                annot_type: "highlight".into(),
                highlighted_text: format!("Otherbook token_{i:04}"),
                ..Default::default()
            });
        }
        assert_eq!(
            bindery_catalogue::annotations::import_extracted_batch(&lib, batch).unwrap(),
            530
        );

        let pane_book1 = Pane::new(Some(id1));
        let filter_book1 = pane_book1.reload_filter();
        // UI load is capped at MAX_SHOWN_ANNOTATIONS (500).
        let shown = load_annotations(&lib, &filter_book1, Some(MAX_SHOWN_ANNOTATIONS)).unwrap();
        assert_eq!(shown.len(), MAX_SHOWN_ANNOTATIONS);

        // Exports pass limit = None and include all 520 matching items for book 1.
        let md_dest = dir.path().join("book1.md");
        export_annotations_to_file(&lib, &filter_book1, "md", &md_dest).unwrap();
        let md = std::fs::read_to_string(&md_dest).unwrap();
        assert!(md.contains("token_0000"));
        assert!(md.contains("token_0519"));
        assert!(!md.contains("Otherbook"));

        let w3c_dest = dir.path().join("book1.jsonld");
        export_annotations_to_file(&lib, &filter_book1, "w3c", &w3c_dest).unwrap();
        let w3c: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&w3c_dest).unwrap()).unwrap();
        let total = w3c.as_array().map_or(0, Vec::len);
        assert_eq!(total, 520, "W3C export must include all 520 annotations");

        // All-books Calibre backup export includes all 530 annotations.
        let mut pane_all = Pane::new(Some(id1));
        pane_all.scope_all = true;
        let filter_all = pane_all.reload_filter();
        let cal_dest = dir.path().join("all.calibre-annotations");
        export_annotations_to_file(&lib, &filter_all, "calibre", &cal_dest).unwrap();
        let cal: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cal_dest).unwrap()).unwrap();
        let exported_count = cal["annotations"].as_array().map_or(0, Vec::len);
        assert_eq!(exported_count, 530);

        // Atomic scope check: W3C export with scope_all (book_id = None) errors cleanly.
        let bad_w3c = dir.path().join("bad.jsonld");
        assert!(export_annotations_to_file(&lib, &filter_all, "w3c", &bad_w3c).is_err());
    }

    #[test]
    fn type_filters_include_underlines_under_highlights_and_annotated_highlights_under_notes() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let f1 = dir.path().join("book1.txt");
        std::fs::write(&f1, "Book one").unwrap();
        let book_id = bindery_catalogue::add(
            &lib,
            &f1,
            &bindery_catalogue::Import {
                title: "Annotated Book".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let batch = vec![
            NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "highlight".into(),
                highlighted_text: "sharedword plain highlight".into(),
                ..Default::default()
            },
            NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "underline".into(),
                highlighted_text: "sharedword decorated underline".into(),
                ..Default::default()
            },
            NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "highlight".into(),
                highlighted_text: "sharedword annotated highlight".into(),
                notes: "Important margin note".into(),
                ..Default::default()
            },
            NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "note".into(),
                notes: "sharedword standalone note".into(),
                ..Default::default()
            },
            NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "bookmark".into(),
                title: "sharedword chapter mark".into(),
                ..Default::default()
            },
        ];
        assert_eq!(
            bindery_catalogue::annotations::import_extracted_batch(&lib, batch).unwrap(),
            5
        );

        for query in ["", "sharedword"] {
            let hl_filter = ReloadFilter {
                book_id: Some(book_id),
                query: query.to_owned(),
                stemming: true,
                type_filter: Some("highlight".into()),
            };
            let highlights = load_annotations(&lib, &hl_filter, None).unwrap();
            assert_eq!(
                highlights.len(),
                3,
                "Highlights filter (query={query:?}) must include both highlights and underline"
            );
            assert!(highlights.iter().any(|a| a.annot_type == "underline"));

            let note_filter = ReloadFilter {
                book_id: Some(book_id),
                query: query.to_owned(),
                stemming: true,
                type_filter: Some("note".into()),
            };
            let notes = load_annotations(&lib, &note_filter, None).unwrap();
            assert_eq!(
                notes.len(),
                2,
                "Notes filter (query={query:?}) must include standalone notes and highlights with notes"
            );
            assert!(
                notes
                    .iter()
                    .any(|a| a.annot_type == "highlight" && a.notes == "Important margin note")
            );
            assert!(notes.iter().any(|a| a.annot_type == "note"));

            let bm_filter = ReloadFilter {
                book_id: Some(book_id),
                query: query.to_owned(),
                stemming: true,
                type_filter: Some("bookmark".into()),
            };
            let bookmarks = load_annotations(&lib, &bm_filter, None).unwrap();
            assert_eq!(bookmarks.len(), 1);
            assert_eq!(bookmarks[0].annot_type, "bookmark");
        }
    }

    #[test]
    fn blank_bookmark_title_disables_submit_and_is_rejected_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let f1 = dir.path().join("book1.txt");
        std::fs::write(&f1, "Book one").unwrap();
        let book_id = bindery_catalogue::add(
            &lib,
            &f1,
            &bindery_catalogue::Import {
                title: "Bookmarks Book".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Seed an existing bookmark named "Bookmark" that would be overwritten on blank title.
        bindery_catalogue::annotations::add(
            &lib,
            &NewAnnotation {
                book_id,
                format: "TXT".into(),
                annot_type: "bookmark".into(),
                title: "Bookmark".into(),
                notes: "Keep original note".into(),
                ..Default::default()
            },
        )
        .unwrap();

        let mut state = State::default();
        state.set_library(crate::Library::open(&lib).unwrap());
        state.select(Some(book_id));
        state.open_annotations(Some(book_id));
        crate::tests::drain_job(&mut state);

        let pane = state.annotations.as_mut().unwrap();
        pane.new_type = 1; // Bookmark
        pane.new_text = TextEdit::new("   ");
        pane.new_note = TextEdit::new("Attempted overwrite note");
        assert!(
            !can_submit_new_annotation(pane),
            "Save must be disabled when bookmark title is blank even if note is non-empty"
        );

        state.add_annotation_entry();
        assert!(!state.busy);
        assert_eq!(state.message_level, theme::StatusLevel::Error);
        assert!(
            state.message.contains("bookmark title"),
            "{}",
            state.message
        );

        let stored = bindery_catalogue::annotations::list(&lib, Some(book_id), None, None).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].notes, "Keep original note");
    }
}
