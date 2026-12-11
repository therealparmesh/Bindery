//! Desktop annotations browser, editor, importer, and exporter across all formats.

use crate::{
    State, Update, dialog,
    theme::{self, Palette},
    ui::{
        BadgeTone, badge, button, card, danger_button, filled_button, heading, headline,
        multiline_field, muted, segmented_control, status_banner, text_field, text_input_control,
        title_sm, tonal_button, top_bar,
    },
};
use bindery_catalogue::annotations::{Annotation, NewAnnotation};
use rune::{El, ScrollSpec, TextEdit, Tx, col, row};
use rune_kit::{Field, ScrollBar};
use std::path::PathBuf;

pub struct Pane {
    pub book_id: Option<i64>,
    pub scope_all: bool,
    pub query: TextEdit,
    pub stemming: bool,
    pub type_filter: usize,
    pub items: Vec<Annotation>,
    pub new_type: usize,
    pub new_color: usize,
    pub new_format_idx: usize,
    pub new_text: TextEdit,
    pub new_location: TextEdit,
    pub new_note: TextEdit,
    pub editing: Option<(i64, TextEdit)>,
    pub confirm_delete: Option<i64>,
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
    pub fn new(book_id: Option<i64>) -> Self {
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
        }
    }

    fn reload_filter(&self, fallback_book_id: Option<i64>) -> ReloadFilter {
        ReloadFilter {
            book_id: if self.scope_all {
                None
            } else {
                self.book_id.or(fallback_book_id)
            },
            query: self.query.text.trim().to_owned(),
            stemming: self.stemming,
            type_filter: TYPE_FILTER_KEYS[self.type_filter].map(str::to_owned),
        }
    }
}

fn load_annotations(
    root: &std::path::Path,
    filter: &ReloadFilter,
) -> crate::actions::Result<Vec<Annotation>> {
    let mut items = if filter.query.is_empty() {
        bindery_catalogue::annotations::list(
            root,
            filter.book_id,
            None,
            filter.type_filter.as_deref(),
        )
        .map_err(|e| e.to_string())?
    } else {
        let mut found = bindery_catalogue::annotations::search(
            root,
            &filter.query,
            filter.stemming,
            filter.book_id,
        )
        .map_err(|e| e.to_string())?;
        if let Some(tf) = filter.type_filter.as_deref() {
            found.retain(|a| a.annot_type.eq_ignore_ascii_case(tf));
        }
        found
    };
    items.truncate(500);
    Ok(items)
}

impl State {
    pub fn open_annotations(&mut self, book_id: Option<i64>) {
        self.annotations = Some(Pane::new(book_id));
        self.clear_message();
        self.refresh_annotations();
    }

    pub fn refresh_annotations(&mut self) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter(None);
        self.run("Loading annotations…", move || {
            let items = load_annotations(&root, &filter)?;
            Ok(Update::Annotations(items, None, false))
        });
    }

    pub fn annotations_loaded(
        &mut self,
        items: Vec<Annotation>,
        notice: Option<String>,
        clear_draft: bool,
    ) {
        if let Some(pane) = self.annotations.as_mut() {
            pane.items = items;
            pane.editing = None;
            pane.confirm_delete = None;
            if clear_draft {
                pane.new_text = TextEdit::new("");
                pane.new_location = TextEdit::new("");
                pane.new_note = TextEdit::new("");
            }
        }
        if let Some(msg) = notice {
            self.set_success(msg);
        } else {
            self.clear_message();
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
                b.formats
                    .get(pane.new_format_idx)
                    .or_else(|| b.formats.first())
            })
            .map(|f| f.name.to_ascii_uppercase())
            .unwrap_or_else(|| "ALL".to_owned());
        let annot_type = NEW_TYPE_KEYS[pane.new_type].to_owned();
        let color = COLOR_KEYS[pane.new_color].to_owned();
        let raw_text = pane.new_text.text.trim().to_owned();
        let notes = pane.new_note.text.trim().to_owned();
        let location = pane.new_location.text.trim().to_owned();
        let (title, highlighted_text) = if annot_type == "bookmark" {
            (raw_text, String::new())
        } else {
            (String::new(), raw_text)
        };
        let filter = pane.reload_filter(Some(book_id));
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
            let items = load_annotations(&root, &filter)?;
            Ok(Update::Annotations(
                items,
                Some("Saved annotation.".into()),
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
        let notes = te.text.clone();
        let filter = pane.reload_filter(None);
        self.run("Updating annotation note…", move || {
            bindery_catalogue::annotations::update_note(&root, id, &notes, None)
                .map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter)?;
            Ok(Update::Annotations(
                items,
                Some("Updated annotation note.".into()),
                false,
            ))
        });
    }

    fn delete_annotation_entry(&mut self, id: i64) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter(None);
        self.run("Deleting annotation…", move || {
            bindery_catalogue::annotations::delete(&root, id).map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter)?;
            Ok(Update::Annotations(
                items,
                Some("Deleted annotation.".into()),
                false,
            ))
        });
    }

    fn import_annotations_file(&mut self, tx: &mut Tx) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let Some(book_id) = pane.book_id.or(self.selected) else {
            self.set_error("Select a book first to import annotations onto it.");
            return;
        };
        let default_fmt = self
            .library
            .as_ref()
            .and_then(|lib| lib.books.iter().find(|b| b.id == book_id))
            .and_then(|b| b.formats.first())
            .map(|f| f.name.to_ascii_uppercase())
            .unwrap_or_else(|| "EPUB".to_owned());
        let fallback_filter = pane.reload_filter(Some(book_id));
        let opts = dialog("Import annotations (PDF, Kindle Clippings, KOReader Lua, Calibre JSON)")
            .filter(
                "Annotations",
                &["pdf", "txt", "lua", "json", "calibre-annotations"],
            );
        tx.open_file(opts, move |s: &mut State, answer, _| {
            let Some(path) = s.picked(answer) else {
                return;
            };
            let root = root.clone();
            let default_fmt = default_fmt.clone();
            let filter = s
                .annotations
                .as_ref()
                .map(|a| a.reload_filter(Some(book_id)))
                .unwrap_or_else(|| fallback_filter.clone());
            s.run("Importing annotations…", move || {
                let n = bindery_catalogue::annotations::import_from_file(
                    &root,
                    book_id,
                    &default_fmt,
                    &path,
                )
                .map_err(|e| e.to_string())?;
                let items = load_annotations(&root, &filter)?;
                Ok(Update::Annotations(
                    items,
                    Some(format!(
                        "Imported {}.",
                        theme::plural(n, "annotation", "annotations")
                    )),
                    false,
                ))
            });
        });
    }

    fn import_annotations_from_reader(&mut self, device_root: PathBuf) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let filter = pane.reload_filter(None);
        self.run("Importing annotations from reader…", move || {
            let (imported, unmatched) =
                bindery_devices::annotations::import_from_mounted(&device_root, &root)
                    .map_err(|e| e.to_string())?;
            let items = load_annotations(&root, &filter)?;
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
            Ok(Update::Annotations(items, Some(msg), false))
        });
    }

    fn export_annotations_as(&mut self, kind: &'static str, tx: &mut Tx) {
        let (Some(root), Some(pane)) = (self.root(), self.annotations.as_ref()) else {
            return;
        };
        let book_id = if pane.scope_all { None } else { pane.book_id };
        let (title, default_name, ext) = match kind {
            "md" => ("Export annotations as Markdown", "annotations.md", "md"),
            "w3c" => (
                "Export annotations as W3C Web Annotation JSON-LD",
                "annotations.jsonld",
                "jsonld",
            ),
            _ => (
                "Export annotations as Calibre JSON",
                "annotations.calibre-annotations",
                "calibre-annotations",
            ),
        };
        let mut opts = dialog(title).filter("Annotations", &[ext]);
        opts.file_name = Some(default_name.to_owned());
        tx.save_file(opts, move |s: &mut State, answer, _| {
            let Some(dest) = s.picked(answer) else {
                return;
            };
            let root = root.clone();
            s.run("Exporting annotations…", move || {
                let dest = crate::actions::export_destination(Some(&root), &dest)?;
                let text = match kind {
                    "md" => bindery_catalogue::annotations::export_markdown(&root, book_id)
                        .map_err(|e| e.to_string())?,
                    "w3c" => {
                        let bid = book_id.ok_or("Select a specific book for W3C export.")?;
                        bindery_catalogue::annotations::export_w3c_json(&root, bid)
                            .map_err(|e| e.to_string())?
                    }
                    _ => bindery_catalogue::annotations::export_calibre_json(&root, book_id)
                        .map_err(|e| e.to_string())?,
                };
                bindery_catalogue::data_files::save_to(&mut text.as_bytes(), &dest, true)
                    .map_err(|e| e.to_string())?;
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
            text_input_control(
                &pane.query,
                "Search annotations",
                "Search highlights, notes, and bookmarks…",
                p,
                ready,
                |s: &mut State| {
                    if let Some(a) = s.annotations.as_mut() {
                        &mut a.query
                    } else {
                        &mut s.scratch_edit
                    }
                },
            )
            .leading_icon(kit.glyph.search)
            .on_submit(|s: &mut State, _| s.refresh_annotations())
            .build(kit)
            .key("ann-search")
            .grow(1.)
            .min_w(220.),
        )
        .child(theme::switch_control(
            "ann-stem",
            "Word forms",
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

    let mut io_row = row()
        .w_full()
        .center_y()
        .gap(6.)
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
        .child(button(
            "ann-import-file",
            "Import file…",
            p,
            ready && active_book.is_some(),
            |s, tx| s.import_annotations_file(tx),
        ));

    if let Some(b) = active_book
        && b.formats.iter().any(|f| f.name.eq_ignore_ascii_case("pdf"))
    {
        let bid = b.id;
        io_row = io_row.child(button(
            "ann-scan-pdf",
            "Scan attached PDF",
            p,
            ready,
            move |s, _| {
                let Some(root) = s.root() else { return };
                let Some(filter) = s.annotations.as_ref().map(|a| a.reload_filter(Some(bid)))
                else {
                    return;
                };
                s.run("Extracting PDF annotations…", move || {
                    let n = bindery_catalogue::annotations::import_book_embedded(&root, bid)
                        .map_err(|e| e.to_string())?;
                    let items = load_annotations(&root, &filter)?;
                    Ok(Update::Annotations(
                        items,
                        Some(format!(
                            "Imported {}.",
                            theme::plural(n, "PDF annotation", "PDF annotations")
                        )),
                        false,
                    ))
                });
            },
        ));
    }

    if let Some(folder) = s.devices.folder.clone() {
        io_row = io_row.child(tonal_button(
            "ann-import-reader",
            "Import from connected reader",
            p,
            ready,
            move |s, _| s.import_annotations_from_reader(folder.clone()),
        ));
    }

    io_row = io_row
        .child(button(
            "ann-export-md",
            "Export Markdown…",
            p,
            ready && !pane.items.is_empty(),
            |s, tx| s.export_annotations_as("md", tx),
        ))
        .child(button(
            "ann-export-json",
            "Export Calibre JSON…",
            p,
            ready && !pane.items.is_empty(),
            |s, tx| s.export_annotations_as("calibre", tx),
        ))
        .child(button(
            "ann-export-w3c",
            "Export W3C JSON-LD…",
            p,
            ready && !pane.items.is_empty() && !pane.scope_all && pane.book_id.is_some(),
            |s, tx| s.export_annotations_as("w3c", tx),
        ));

    card(p).padding(16.).gap(10.).child(controls).child(io_row)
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
        .padding(16.)
        .gap(8.)
        .child(heading(
            format!("Add annotation to “{}”", book.title),
            15.,
            p,
        ))
        .child(meta_row)
        .child(
            row()
                .w_full()
                .gap(8.)
                .child(
                    text_field(
                        &pane.new_text,
                        "ann-new-text",
                        if pane.new_type == 1 {
                            "Bookmark title"
                        } else {
                            "Highlighted passage"
                        },
                        if pane.new_type == 1 {
                            "Bookmark title…"
                        } else {
                            "Highlighted passage or quote…"
                        },
                        p,
                        ready,
                        |s: &mut State| {
                            if let Some(a) = s.annotations.as_mut() {
                                &mut a.new_text
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    )
                    .grow(2.),
                )
                .child(
                    text_field(
                        &pane.new_location,
                        "ann-new-location",
                        "Location / chapter / page",
                        "Page, chapter, or location…",
                        p,
                        ready,
                        |s: &mut State| {
                            if let Some(a) = s.annotations.as_mut() {
                                &mut a.new_location
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    )
                    .grow(1.),
                ),
        )
        .child(
            Field::new()
                .label("Note")
                .control(multiline_field(
                    &pane.new_note,
                    "ann-new-note",
                    "Annotation note",
                    p,
                    ready,
                    |s: &mut State| {
                        if let Some(a) = s.annotations.as_mut() {
                            &mut a.new_note
                        } else {
                            &mut s.scratch_edit
                        }
                    },
                ))
                .build(kit),
        )
        .child(row().child(filled_button(
            "ann-add-submit",
            "Save annotation",
            p,
            ready
                && (!pane.new_text.text.trim().is_empty() || !pane.new_note.text.trim().is_empty()),
            |s, _| s.add_annotation_entry(),
        )))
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
    let mut item_card = card(p).key(format!("ann-item-{id}")).padding(14.).gap(6.);
    let mut hdr = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(title_sm(ann.book_title.clone(), p).grow(1.))
        .child(badge(&ann.format, BadgeTone::Primary, p))
        .child(badge(
            display_annot_type(&ann.annot_type),
            BadgeTone::Neutral,
            p,
        ));
    if !ann.location.is_empty() {
        hdr = hdr.child(badge(&ann.location, BadgeTone::Subtle, p));
    }
    item_card = item_card.child(hdr);

    let quote = if !ann.highlighted_text.is_empty() {
        &ann.highlighted_text
    } else {
        &ann.title
    };
    if !quote.is_empty() {
        item_card = item_card.child(
            col()
                .w_full()
                .px(10.)
                .py(6.)
                .radius(6.)
                .fill(p.surface_container_high)
                .child(muted(format!("“{quote}”"), p)),
        );
    }

    if let Some((edit_id, ref edit_te)) = pane.editing
        && edit_id == id
    {
        item_card
            .child(multiline_field(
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
            ))
            .child(
                row()
                    .gap(6.)
                    .child(filled_button(
                        &format!("ann-edit-save-{id}"),
                        "Save note",
                        p,
                        ready,
                        move |s, _| s.save_annotation_edit(id),
                    ))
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
                    )),
            )
    } else {
        if !ann.notes.is_empty() {
            item_card = item_card.child(muted(&ann.notes, p));
        }
        let existing_note = ann.notes.clone();
        let confirming = pane.confirm_delete == Some(id);
        let mut actions = row().gap(6.).child(button(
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
            actions = actions
                .child(danger_button(
                    &format!("ann-del-confirm-{id}"),
                    "Confirm delete",
                    p,
                    ready,
                    true,
                    move |s, _| s.delete_annotation_entry(id),
                ))
                .child(button(
                    &format!("ann-del-cancel-{id}"),
                    "Cancel",
                    p,
                    ready,
                    |s, _| {
                        if let Some(a) = s.annotations.as_mut() {
                            a.confirm_delete = None;
                        }
                    },
                ));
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
        }
        item_card.child(actions)
    }
}

pub fn view(s: &State, pane: &Pane, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let ready = !s.busy;
    let active_book = pane.book_id.or(s.selected).and_then(|id| {
        s.library
            .as_ref()
            .and_then(|lib| lib.books.iter().find(|b| b.id == id))
    });
    let page_title = if !pane.scope_all
        && let Some(b) = active_book
    {
        format!("Annotations — {}", b.title)
    } else {
        "Annotations".to_owned()
    };

    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline(page_title, p).grow(1.))
        .child(button(
            "annotations-close",
            "Back to library",
            p,
            ready,
            |s, _| {
                s.annotations = None;
                s.focused_inputs.clear();
                s.refresh();
            },
        ));

    let mut content = col()
        .w(960.)
        .h_full()
        .min_h(0.)
        .gap(12.)
        .child(annotations_controls_card(s, pane, active_book, p));

    if !s.message.is_empty() {
        content = content.child(status_banner(&s.message, s.message_level, s.busy, p));
    }

    if let Some(book) = active_book {
        content = content.child(add_annotation_card(pane, book, ready, p));
    }

    let mut list = col().w_full().gap(8.).shrink_by(0.);
    if pane.items.is_empty() {
        let filtered = !pane.query.text.trim().is_empty() || pane.type_filter != 0;
        let mut empty_card = card(p)
            .key("ann-empty")
            .center()
            .py(28.)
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
                        "Try broadening your search query or clearing active annotation filters."
                    } else {
                        "Add a highlight, bookmark, or note above, or import from a PDF, Kindle My Clippings.txt, Kobo reader, KOReader sidecar, or Calibre JSON."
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
    }

    let scroll = col()
        .key("ann-scroll")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list)
        .scroll_bar(kit);

    col()
        .key("annotations-pane")
        .w_full()
        .h_full()
        .fill(p.surface)
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if matches!(k.key, rune::Key::Escape) {
                if let Some(a) = s.annotations.as_mut() {
                    if a.editing.is_some() {
                        a.editing = None;
                        return true;
                    }
                    if a.confirm_delete.is_some() {
                        a.confirm_delete = None;
                        return true;
                    }
                }
                s.annotations = None;
                s.focused_inputs.clear();
                s.refresh();
                return true;
            }
            false
        })
        .child(top_bar(bar, p))
        .child(
            row()
                .w_full()
                .min_h(0.)
                .grow(1.)
                .padding(20.)
                .child(rune::el().grow(1.))
                .child(content.child(scroll))
                .child(rune::el().grow(1.)),
        )
}
