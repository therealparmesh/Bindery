//! Desktop book-body search, separate from catalogue metadata filtering.
use crate::{
    State, Update,
    theme::Palette,
    ui::{
        badge, button, card, chip_button, filled_button, headline, muted, status_banner,
        text_field, title_sm, top_bar,
    },
};
use bindery_catalogue::full_text::Results;
use rune::{El, ScrollSpec, TextEdit, col, row};

pub struct Pane {
    query: TextEdit,
    stemming: bool,
    result: Option<Results>,
    page: usize,
}
impl Default for Pane {
    fn default() -> Self {
        Self {
            query: TextEdit::new(""),
            stemming: true,
            result: None,
            page: 0,
        }
    }
}

impl State {
    fn find_book_text(&mut self) {
        let (Some(root), Some(pane)) = (self.root(), self.full_text.as_ref()) else {
            return;
        };
        let query = pane.query.text.trim().to_owned();
        let stemming = pane.stemming;
        self.run(
            "Searching book text and indexing changed formats…",
            move || {
                let result = bindery_catalogue::full_text::search(&root, &query, stemming)
                    .map_err(|e| e.to_string())?;
                Ok(Update::FullText(result))
            },
        );
    }
    pub fn text_results(&mut self, results: Results) {
        if let Some(p) = &mut self.full_text {
            p.page = 0;
            self.message = format!("{} matching formats", results.hits.len());
            p.result = Some(results);
        }
    }
}

pub fn view(s: &State, pane: &Pane, p: Palette) -> El {
    let ready = !s.busy;
    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline("Find in book text", p).grow(1.))
        .child(button(
            "book-text-close",
            "Back to library",
            p,
            ready,
            |s, _| s.full_text = None,
        ));

    let mut content = col().w(920.).h_full().min_h(0.).gap(14.).child(
        card(p).padding(16.).child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text_field(
                        &pane.query,
                        "book-text-query",
                        "Words or phrase",
                        "Search inside all books (use quotes for an exact phrase)…",
                        p,
                        ready,
                        |s: &mut State| {
                            if let Some(p) = s.full_text.as_mut() {
                                &mut p.query
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    )
                    .grow(1.)
                    .min_w(0.)
                    .on_submit(|s: &mut State, _| s.find_book_text()),
                )
                .child(chip_button(
                    "book-text-stem",
                    if pane.stemming {
                        "Word forms: On"
                    } else {
                        "Word forms: Off"
                    },
                    pane.stemming,
                    p,
                    ready,
                    |s, _| {
                        if let Some(ft) = &mut s.full_text {
                            ft.stemming = !ft.stemming;
                            ft.result = None;
                        }
                    },
                ))
                .child(filled_button(
                    "book-text-go",
                    "Search",
                    p,
                    ready && !pane.query.text.trim().is_empty(),
                    |s, _| s.find_book_text(),
                )),
        ),
    );

    if let Some(results) = &pane.result {
        let n = results.hits.len();
        let status = if results.unreadable == 0 {
            format!("{n} matching formats")
        } else {
            format!(
                "{n} matching formats · {} unreadable formats skipped",
                results.unreadable
            )
        };
        content = content.child(row().center_y().gap(8.).child(badge(
            status,
            p.secondary_container,
            p.on_secondary_container,
        )));
        let mut list_inner = col().w_full().gap(8.).shrink_by(0.);
        for hit in results.hits.iter().skip(25 * pane.page).take(25) {
            let id = hit.book_id;
            let title = s
                .library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == id))
                .map(|b| b.title.as_str())
                .unwrap_or("Untitled book");
            let snippet = hit.snippet.split_whitespace().collect::<Vec<_>>().join(" ");
            list_inner = list_inner.child(
                card(p)
                    .padding(14.)
                    .gap(6.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.)
                            .child(button(
                                &format!("text-hit-{id}-{}", hit.format),
                                &format!("{title} · {}", hit.format),
                                p,
                                ready,
                                move |s, _| {
                                    s.full_text = None;
                                    s.query = TextEdit::new("");
                                    s.selected = Some(id);
                                    s.filter();
                                },
                            ))
                            .child(badge(
                                &hit.format,
                                p.surface_container_high,
                                p.on_surface_variant,
                            )),
                    )
                    .child(muted(snippet, p)),
            );
        }
        if results.hits.is_empty() {
            list_inner = list_inner.child(
                card(p)
                    .center()
                    .py(32.)
                    .gap(6.)
                    .child(title_sm("No passages matched your query", p))
                    .child(
                        muted(
                            "Try different keywords or toggle Word forms to broaden matches.",
                            p,
                        )
                        .align(rune::Align::Center),
                    ),
            );
        }
        let list = crate::theme::with_scroll_bar(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list_inner),
            p,
        );
        content = content.child(list);
        if n > 25 {
            content = content.child(
                row()
                    .gap(8.)
                    .child(button(
                        "book-text-prev",
                        "Previous",
                        p,
                        ready && pane.page > 0,
                        |s, _| {
                            if let Some(ft) = &mut s.full_text {
                                ft.page = ft.page.saturating_sub(1);
                            }
                        },
                    ))
                    .child(button(
                        "book-text-next",
                        "Next",
                        p,
                        ready && (pane.page + 1) * 25 < n,
                        |s, _| {
                            if let Some(ft) = &mut s.full_text {
                                ft.page += 1
                            }
                        },
                    )),
            );
        }
    } else if !s.busy {
        content = content.child(
            card(p)
                .center()
                .py(36.)
                .gap(6.)
                .child(title_sm("Search across your entire library's text", p))
                .child(
                    muted(
                        "Enter words or an exact phrase in double quotes. Newly added formats are indexed automatically.",
                        p,
                    )
                    .align(rune::Align::Center),
                ),
        );
    }

    if !s.message.is_empty() {
        content = content.child(
            row()
                .key("fulltext-status")
                .w_full()
                .child(status_banner(&s.message, s.busy, p)),
        );
    }

    col()
        .key("screen-fulltext")
        .fill(p.surface)
        .w_full()
        .h_full()
        .child(top_bar(bar, p))
        .child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .padding(20.)
                .child(rune::el().grow(1.))
                .child(content)
                .child(rune::el().grow(1.)),
        )
}
