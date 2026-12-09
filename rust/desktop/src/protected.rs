use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, filled_button, heading, headline, muted, segmented_control,
        tonal_button,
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
        self.tools_visible = false;
        self.close_devices();
        self.protected.visible = true;
        self.focused_inputs.clear();
        self.clear_message();
    }
    pub fn set_kobo_source(&mut self, source: PathBuf, books: Vec<Book>) {
        self.protected.source = Some(source);
        self.protected.selected.clear();
        self.protected.page = 0;
        self.set_info(format!(
            "Found {}.",
            crate::theme::plural(books.len(), "Kobo title", "Kobo titles")
        ));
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
            let level = if errors.is_empty() {
                crate::theme::StatusLevel::Success
            } else {
                msg.push_str(&format!("\n{}", errors.join("\n")));
                crate::theme::StatusLevel::Error
            };
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
        });
    }
}
pub fn view(s: &State, p: Palette) -> El {
    let pane = &s.protected;
    let ready = !s.busy;
    let key_name = pane
        .key
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Choose key or password file…".into());

    let mut body = col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .gap(12.)
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if matches!(k.key, rune::Key::Escape) {
                s.protected = Pane::default();
                return true;
            }
            false
        })
        .child(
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
                )),
        )
        .child(
            row()
                .w_full()
                .gap(16.)
                .child(
                    card(p)
                        .grow(1.)
                        .min_w(0.)
                        .padding(18.)
                        .gap(12.)
                        .child(heading("Import with local key or password file", 17., p))
                        .child(muted(
                            "Provide an exported Kobo, Adobe, NOOK, Kindle/Mobipocket PID, KFX, eReader, or PDF password file. Keys remain in memory for this session only.",
                            p,
                        ))
                        .child(
                            row()
                                .gap(8.)
                                .flex_wrap()
                                .child(tonal_button(
                                    "choose-import-key",
                                    &key_name,
                                    p,
                                    ready,
                                    |_, tx| {
                                        tx.open_file(
                                            dialog("Choose an exported key or password file"),
                                            |s: &mut State, result, _| {
                                                if let Some(path) = s.picked(result) {
                                                    s.protected.key = Some(path)
                                                }
                                            },
                                        )
                                    },
                                ))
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
                                                                Ok(Some(id)) => format!(
                                                                    "{name}: added as book {id}"
                                                                ),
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
                                                    let level = if had_error {
                                                        crate::theme::StatusLevel::Error
                                                    } else {
                                                        crate::theme::StatusLevel::Success
                                                    };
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
                    card(p)
                        .grow(1.)
                        .min_w(0.)
                        .padding(18.)
                        .gap(12.)
                        .child(heading("Kobo Desktop or mounted Kobo reader", 17., p))
                        .child(muted(
                            "Scan a Kobo Desktop library folder or connected Kobo reader to select downloaded titles for import.",
                            p,
                        ))
                        .child(row().child(tonal_button(
                            "browse-kobo",
                            "Choose Kobo folder or reader…",
                            p,
                            ready,
                            |_, tx| {
                                tx.open_folder(
                                    dialog("Choose the Kobo Desktop library or mounted Kobo reader"),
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

    let policies = ["Skip duplicates", "Add missing EPUB", "Create new book"];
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
                ready,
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
            .child(button("kobo-clear", "Clear selection", p, ready, |s, _| {
                s.protected.selected.clear()
            }))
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
        let status = if !book.downloaded {
            " · Download required"
        } else if book.protected {
            " · Key required"
        } else {
            ""
        };
        let author = if book.author.is_empty() {
            String::new()
        } else {
            format!(" — {}", book.author)
        };
        let label = format!("{}{}{}", book.title, author, status);
        let row_key = format!("kobo-book-{idx}");
        list_inner = list_inner.child(
            rune_kit::Checkbox::new(selected)
                .label(&label)
                .disabled(!(ready && book.downloaded))
                .on_toggle(move |s: &mut State| {
                    if !s.protected.selected.remove(&id) {
                        s.protected.selected.insert(id.clone());
                    }
                })
                .build(kit)
                .key(row_key),
        );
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
