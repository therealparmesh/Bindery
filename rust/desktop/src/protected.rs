use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, chip_button, filled_button, heading, headline, muted,
        tonal_button,
    },
};
use bindery_catalogue::protected::{
    self, Duplicates,
    kobo::{Book, Library as Kobo},
};
use rune::{El, ScrollSpec, col, row};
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
        self.devices.visible = false;
        self.protected.visible = true;
        self.message.clear()
    }
    pub fn set_kobo_source(&mut self, source: PathBuf, books: Vec<Book>) {
        self.protected.source = Some(source);
        self.protected.selected.clear();
        self.protected.page = 0;
        self.message = format!("Found {} Kobo titles.", books.len());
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
            let mut msg = format!("Imported {added} books. Skipped {duplicates} duplicates.");
            if !errors.is_empty() {
                msg.push_str(&format!("\n{}", errors.join("\n")))
            }
            Ok(Update::Catalogue(crate::Library::open(&root)?, msg))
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
                                                    for file in files {
                                                        let name = file
                                                            .file_name()
                                                            .unwrap_or_default()
                                                            .to_string_lossy();
                                                        rows.push(
                                                            match protected::import_file(
                                                                &root, &file, &key,
                                                            ) {
                                                                Ok(Some(id)) => format!(
                                                                    "{name}: added as book {id}"
                                                                ),
                                                                Ok(None) => {
                                                                    format!("{name}: duplicate")
                                                                }
                                                                Err(e) => format!("{name}: {e}"),
                                                            },
                                                        )
                                                    }
                                                    Ok(Update::Catalogue(
                                                        crate::Library::open(&root)?,
                                                        rows.join("\n"),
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

    let policies = [
        "Duplicates: Skip",
        "Duplicates: Add missing EPUB",
        "Duplicates: Create new book",
    ];
    body = body.child(
        row()
            .key("kobo-controls")
            .gap(8.)
            .center_y()
            .flex_wrap()
            .child(chip_button(
                "kobo-duplicates",
                policies[pane.duplicates],
                pane.duplicates != 0,
                p,
                ready,
                |s, _| s.protected.duplicates = (s.protected.duplicates + 1) % 3,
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
                format!("{} titles", pane.books.len()),
                BadgeTone::Neutral,
                p,
            )),
    );

    let mut list_inner = col().w_full().gap(4.).shrink_by(0.);
    for book in pane.books.iter().skip(pane.page * 50).take(50) {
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
        let label = format!(
            "{}{}{}{}",
            if selected { "✓ " } else { "" },
            book.title,
            author,
            status
        );
        list_inner = list_inner.child(chip_button(
            &format!("kobo-book-{id}"),
            &label,
            selected,
            p,
            ready && book.downloaded,
            move |s, _| {
                if !s.protected.selected.remove(&id) {
                    s.protected.selected.insert(id.clone());
                }
            },
        ));
    }
    let list = crate::theme::with_scroll_bar(
        col()
            .key("kobo-list")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list_inner),
        p,
    );
    body.child(list).child(
        row()
            .key("kobo-pager")
            .gap(8.)
            .child(button(
                "kobo-prev",
                "Previous",
                p,
                ready && pane.page > 0,
                |s, _| s.protected.page = s.protected.page.saturating_sub(1),
            ))
            .child(button(
                "kobo-next",
                "Next",
                p,
                ready && (pane.page + 1) * 50 < pane.books.len(),
                |s, _| s.protected.page += 1,
            )),
    )
}
