use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, filled_button, heading, headline, muted, segmented_control,
        title_sm, tonal_button,
    },
};
use bindery_catalogue::protected::{
    self, Duplicates,
    kobo::{Book, Library as Kobo},
};
use rune::{El, ScrollSpec, col, row};
use rune_kit::ScrollBar;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Default)]
pub struct Pane {
    pub visible: bool,
    source: Option<PathBuf>,
    pub(crate) key: Option<PathBuf>,
    books: Vec<Book>,
    selected: BTreeSet<String>,
    duplicates: usize,
    page: usize,
}
impl State {
    pub fn open_protected(&mut self) {
        self.close_tools();
        self.close_devices();
        self.protected.visible = true;
        self.focused_inputs.clear();
        self.clear_message();
    }
    pub fn set_kobo_source(&mut self, source: PathBuf, books: Vec<Book>) {
        self.protected.source = Some(source);
        self.protected.selected.clear();
        self.protected.page = 0;
        self.clear_message();
        self.protected.books = books
    }
    fn import_selected_kobo(&mut self) {
        let (Some(root), Some(source)) = (self.root(), self.protected.source.clone()) else {
            return;
        };
        let books: Vec<_> = self
            .protected
            .books
            .iter()
            .filter(|b| self.protected.selected.contains(&b.id))
            .cloned()
            .collect();
        let key = self.protected.key.clone();
        let policy = match self.protected.duplicates {
            1 => Duplicates::AddMissingFormat,
            2 => Duplicates::NewBook,
            _ => Duplicates::Skip,
        };
        self.run("Importing Kobo titles…", move || {
            let kobo = Kobo::open(&source).map_err(|e| e.to_string())?;
            let mut added = 0;
            let mut duplicates = 0;
            let mut errors = Vec::new();
            for book in books {
                match protected::import_kobo(&root, &kobo, &book, key.as_deref(), policy) {
                    Ok(Some(_)) => added += 1,
                    Ok(None) => duplicates += 1,
                    Err(e) => errors.push(format!("{}: {e}", book.title)),
                }
            }
            let mut msg = format!(
                "Imported {}. Skipped {}.",
                crate::theme::plural(added, "book", "books"),
                crate::theme::plural(duplicates, "duplicate", "duplicates")
            );
            if !errors.is_empty() {
                msg.push_str(&format!("\n{}", errors.join("\n")));
            }
            let level = import_status_level(added, !errors.is_empty());
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}

pub(crate) fn import_status_level(added: usize, had_error: bool) -> crate::theme::StatusLevel {
    if had_error {
        crate::theme::StatusLevel::Error
    } else if added == 0 {
        crate::theme::StatusLevel::Info
    } else {
        crate::theme::StatusLevel::Success
    }
}
pub fn view(s: &State, p: Palette) -> El {
    let pane = &s.protected;
    let ready = !s.busy;
    let key_name = if pane.key.is_some() {
        "Change key or password file…"
    } else {
        "Choose key or password file…"
    };
    let key_help = pane
        .key
        .as_deref()
        .and_then(|path| path.file_name())
        .map_or_else(
            || key_name.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
    let source_panel = |title: &str, description: &str| {
        if pane.source.is_some() {
            col().grow(1.).min_w(0.)
        } else {
            card(p)
                .grow(1.)
                .min_w(0.)
                .padding(18.)
                .gap(12.)
                .child(heading(title, 17., p).wrap())
                .child(muted(description, p))
        }
    };

    let mut body = col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .gap(12.)
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if crate::ui::is_plain_escape(k) {
                s.protected = Pane::default();
                return true;
            }
            false
        })
        .child(crate::theme::top_bar(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(headline("Import purchased books", p).grow(1.))
                .child(button(
                    "close-import",
                    "Back to library",
                    p,
                    ready,
                    |s, _| {
                        s.protected = Pane::default();
                    },
                )), p))
        .child(
            row()
                .w_full()
                .gap(16.)
                .child(
                    source_panel(
                        "Import with a key or password file",
                        "Choose an exported key, device ID, or password file for your books. Bindery uses it only for this session.",
                    )
                        .child(
                            row()
                                .gap(8.)
                                .flex_wrap()
                                .child(tonal_button(
                                    "choose-import-key",
                                    key_name,
                                    p,
                                    ready,
                                    |_, tx| {
                                        tx.open_file(
                                            dialog("Choose an exported key or password file"),
                                            |s: &mut State, result, _| {
                                                if s.protected.visible && let Some(path) = s.picked(result) {
                                                    s.protected.key = Some(path)
                                                }
                                            },
                                        )
                                    },
                                ).help(key_help))
                                .child(filled_button(
                                    "import-protected-files",
                                    "Add book files…",
                                    p,
                                    ready && pane.key.is_some(),
                                    |_, tx| {
                                        tx.open_files(
                                            dialog("Choose purchased ebook files"),
                                            |s: &mut State, result, _| {
                                                let (Some(files), Some(key), Some(root)) = (
                                                    s.picked(result),
                                                    s.protected.key.clone(),
                                                    s.root(),
                                                ) else {
                                                    return;
                                                };
                                                if files.is_empty() {
                                                    return;
                                                }
                                                s.run("Importing purchased books…", move || {
                                                    let mut rows = Vec::new();
                                                    let mut added = 0usize;
                                                    let mut had_error = false;
                                                    for file in &files {
                                                        let name = file
                                                            .file_name()
                                                            .unwrap_or_default()
                                                            .to_string_lossy();
                                                        rows.push(
                                                            match protected::import_file(
                                                                &root, file, &key,
                                                            ) {
                                                                Ok(Some(_)) => {
                                                                    added += 1;
                                                                    format!("{name}: added")
                                                                }
                                                                Ok(None) => {
                                                                    format!("{name}: duplicate")
                                                                }
                                                                Err(e) => {
                                                                    had_error = true;
                                                                    format!("{name}: {e}")
                                                                }
                                                            },
                                                        )
                                                    }
                                                    let level =
                                                        import_status_level(added, had_error);
                                                    Ok(Update::Catalogue(
                                                        crate::Library::open(&root)?,
                                                        rows.join("\n"),
                                                        level,
                                                    ))
                                                });
                                            },
                                        )
                                    },
                                )),
                        ),
                )
                .child(
                    source_panel(
                        "Kobo Desktop or connected Kobo reader",
                        "Choose your Kobo Desktop library or a connected Kobo reader to see which books are available to import.",
                    )
                        .child(row().child(tonal_button(
                            "browse-kobo",
                            "Choose Kobo folder or reader…",
                            p,
                            ready,
                            |_, tx| {
                                tx.open_folder(
                                    dialog(
                                        "Choose the Kobo Desktop library or connected Kobo reader",
                                    ),
                                    |s: &mut State, result, _| {
                                        if !s.protected.visible {
                                            return;
                                        }
                                        if let Some(path) = s.picked(result) {
                                            s.run("Finding Kobo titles…", move || {
                                                let books = Kobo::open(&path)
                                                    .and_then(|lib| lib.books())
                                                    .map_err(|e| e.to_string())?;
                                                Ok(Update::Kobo(path, books))
                                            })
                                        }
                                    },
                                )
                            },
                        ))),
                ),
        );

    if pane.source.is_none() {
        return body;
    }

    if pane.books.is_empty() {
        return body.child(muted(
            "No Kobo titles found. Choose another folder or reader.",
            p,
        ));
    }

    let policies = ["Skip duplicates", "Add missing format", "Add as new book"];
    body = body.child(
        row()
            .key("kobo-controls")
            .gap(8.)
            .center_y()
            .flex_wrap()
            .child(segmented_control(
                "kobo-duplicates",
                "Duplicate handling",
                &policies,
                pane.duplicates,
                p,
                ready,
                |s, idx, _| s.protected.duplicates = idx,
            ))
            .child(button(
                "kobo-select-all",
                "Select downloaded",
                p,
                ready && pane.books.iter().any(|b| b.downloaded),
                |s, _| {
                    s.protected.selected = s
                        .protected
                        .books
                        .iter()
                        .filter(|b| b.downloaded)
                        .map(|b| b.id.clone())
                        .collect()
                },
            ))
            .child(button(
                "kobo-clear",
                "Clear selection",
                p,
                ready && !pane.selected.is_empty(),
                |s, _| s.protected.selected.clear(),
            ))
            .child(filled_button(
                "kobo-add",
                &format!("Import selected ({})", pane.selected.len()),
                p,
                ready && !pane.selected.is_empty(),
                |s, _| s.import_selected_kobo(),
            ))
            .child(badge(
                crate::theme::plural(pane.books.len(), "title", "titles"),
                BadgeTone::Neutral,
                p,
            )),
    );

    let kit = crate::theme::kit_ref(p);
    let mut list_inner = col().w_full().gap(4.).shrink_by(0.);
    for (idx, book) in pane.books.iter().skip(pane.page * 50).take(50).enumerate() {
        let id = book.id.clone();
        let selected = pane.selected.contains(&id);
        let row_key = format!("kobo-book-{idx}");
        let mut info = col()
            .grow(1.)
            .min_w(0.)
            .gap(2.)
            .child(title_sm(&book.title, p).min_w(0.).truncate());
        if !book.author.is_empty() {
            info = info.child(muted(&book.author, p).min_w(0.).truncate());
        }
        let mut book_row = row()
            .w_full()
            .center_y()
            .gap(8.)
            .px(10.)
            .py(6.)
            .radius(8.)
            .fill(if selected {
                p.primary_container.alpha(0.35)
            } else {
                p.surface_container_low
            })
            .child(
                rune_kit::Checkbox::new(selected)
                    .label(&book.title)
                    .hide_label()
                    .disabled(!(ready && book.downloaded))
                    .on_toggle(move |s: &mut State| {
                        if !s.protected.selected.remove(&id) {
                            s.protected.selected.insert(id.clone());
                        }
                    })
                    .build(kit)
                    .key(row_key),
            )
            .child(info);
        if !book.downloaded {
            book_row = book_row.child(
                badge("Not downloaded", BadgeTone::Subtle, p)
                    .key(format!("kobo-book-status-{idx}")),
            );
        } else if book.protected {
            book_row = book_row.child(
                badge("Key needed", BadgeTone::Tertiary, p).key(format!("kobo-book-status-{idx}")),
            );
        }
        list_inner = list_inner.child(book_row);
    }
    let list = col()
        .key("kobo-list")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(list_inner)
        .scroll_bar(kit);
    let body = body.child(list);
    if pane.books.len() > 50 {
        let total_pages = pane.books.len().div_ceil(50);
        body.child(
            row()
                .key("kobo-pager")
                .center_y()
                .gap(8.)
                .child(button(
                    "kobo-prev",
                    "Previous",
                    p,
                    ready && pane.page > 0,
                    |s, _| s.protected.page = s.protected.page.saturating_sub(1),
                ))
                .child(muted(format!("Page {} of {total_pages}", pane.page + 1), p))
                .child(button(
                    "kobo-next",
                    "Next",
                    p,
                    ready && (pane.page + 1) * 50 < pane.books.len(),
                    |s, _| s.protected.page += 1,
                )),
        )
    } else {
        body
    }
}
