//! Desktop book-body search, separate from catalogue metadata filtering.
use crate::{
    State, Update,
    theme::{self, Palette},
    ui::{BadgeTone, badge, button, card, filled_button, headline, muted, title_sm},
};
use bindery_catalogue::full_text::Results;
use rune::{El, ScrollSpec, TextEdit, col, row};
use rune_kit::{ScrollBar, Toolbar};

pub(crate) struct Pane {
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
        if query.is_empty() {
            return;
        }
        let stemming = pane.stemming;
        self.run("Searching inside your books…", move || {
            let result = bindery_catalogue::full_text::search(&root, &query, stemming)
                .map_err(|e| e.to_string())?;
            Ok(Update::FullText(result))
        });
    }
    pub(crate) fn text_results(&mut self, results: Results) {
        if let Some(p) = &mut self.full_text {
            let count = results.hits.len();
            p.page = 0;
            p.result = Some(results);
            self.set_info(format!(
                "Found {}.",
                theme::plural(count, "match", "matches")
            ));
        }
    }
}

pub(crate) fn view(s: &State, pane: &Pane, insets: rune::ChromeInsets, p: Palette) -> El {
    let ready = !s.busy;
    let bar = Toolbar::new()
        .leading(headline("Find in book text", p))
        .trailing(button(
            "book-text-close",
            "Back to library",
            p,
            ready,
            |s, _| {
                s.full_text = None;
                s.focused_inputs.clear();
            },
        ));

    let mut content = col()
        .w_full()
        .min_w(0.)
        .max_w(960.)
        .h_full()
        .min_h(0.)
        .gap(16.)
        .child(
            card(p).key("full-text-search-card").child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        theme::search_input_control(
                            &pane.query,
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
                            |s: &mut State, _| {
                                if let Some(p) = s.full_text.as_mut() {
                                    p.query.replace_text("");
                                    p.result = None;
                                    p.page = 0;
                                }
                            },
                        )
                        .on_submit(|s: &mut State, _| s.find_book_text())
                        .build(theme::kit_ref(p))
                        .key("book-text-query")
                        .grow(1.)
                        .min_w(0.),
                    )
                    .child(theme::switch_control(
                        "book-text-stem",
                        "Match word variations",
                        pane.stemming,
                        p,
                        ready,
                        |s| {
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
        let mut status_row = row()
            .key("full-text-status-row")
            .center_y()
            .gap(8.)
            .child(badge(
                theme::plural(n, "match", "matches"),
                BadgeTone::Neutral,
                p,
            ));
        if results.unreadable > 0 {
            status_row = status_row.child(
                badge(
                    format!("{} unreadable", results.unreadable),
                    BadgeTone::Subtle,
                    p,
                )
                .key("full-text-unreadable"),
            );
        }
        content = content.child(status_row);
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
            let title_owned = title.to_owned();
            let snippet_display = snippet.clone();
            let a11y_label = format!("{title} ({})", hit.format);
            list_inner = list_inner.child(
                rune_kit::ListRow::new(a11y_label)
                    .key(format!("text-hit-{id}-{}", hit.format))
                    .title_with(move |font, ink| {
                        col()
                            .w_full()
                            .min_w(0.)
                            .gap(4.)
                            .child(
                                rune::text(title_owned)
                                    .font(font)
                                    .color(ink)
                                    .truncate()
                                    .w_full(),
                            )
                            .child(muted(snippet_display, p).wrap_anywhere().w_full())
                    })
                    .trailing_accessory(badge(&hit.format, BadgeTone::Subtle, p))
                    .disabled(!ready)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.reveal_library_book(id);
                        }
                    })
                    .build(theme::kit_ref(p))
                    .description(snippet)
                    .padding(16.)
                    .radius(14.)
                    .fill(p.surface_container_low)
                    .border(1., p.outline_variant),
            );
        }
        if results.hits.is_empty() {
            let empty_hint = if pane.stemming {
                "Try fewer or different keywords."
            } else {
                "Try different keywords or turn on Match word variations to broaden results."
            };
            list_inner = list_inner.child(
                col()
                    .key("full-text-no-hits")
                    .w_full()
                    .center()
                    .py(32.)
                    .px(20.)
                    .gap(8.)
                    .child(title_sm("No passages matched your search", p))
                    .child(muted(empty_hint, p).align(rune::Align::Center)),
            );
        }
        let list = col()
            .key("full-text-results-scroll")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list_inner)
            .scroll_bar(theme::kit_ref(p));
        content = content.child(list);
        if n > 25 {
            let total_pages = n.div_ceil(25);
            content = content.child(
                row()
                    .key("full-text-pager")
                    .center_y()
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
                    .child(muted(format!("Page {} of {total_pages}", pane.page + 1), p))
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
            col()
                .key("full-text-empty-prompt")
                .w_full()
                .grow(1.)
                .center()
                .py(32.)
                .px(20.)
                .gap(8.)
                .child(title_sm("Search across your entire library’s text", p))
                .child(
                    muted(
                        "Enter words or an exact phrase in double quotes. Newly added books are indexed automatically.",
                        p,
                    )
                    .align(rune::Align::Center),
                ),
        );
    }

    let mut root = col()
        .key("screen-fulltext")
        .fill(p.surface)
        .w_full()
        .h_full()
        .on_escape(|s: &mut State, _| {
            if !s.busy {
                s.full_text = None;
                s.focused_inputs.clear();
            }
        })
        .child(theme::top_bar_toolbar(bar, insets, p))
        .child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .padding(20.)
                .child(rune::el().grow(1.))
                .child(content)
                .child(rune::el().grow(1.)),
        );
    if let Some(footer) = crate::ui::status_banner_footer(s, "fulltext-status", 20., p) {
        root = root.child(footer);
    }
    root
}
