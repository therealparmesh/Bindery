//! Desktop book-body search, separate from catalogue metadata filtering.
use crate::{
    State, Update,
    ui::{button, heading, muted},
};
use calibre_catalogue::full_text::Results;
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};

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
                let result = calibre_catalogue::full_text::search(&root, &query, stemming)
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

pub fn view(s: &State, p: &Pane, t: Theme) -> El {
    let ready = !s.busy;
    let mut panel = col()
        .fill(t.bg)
        .padding(18.)
        .w_full()
        .h_full()
        .gap(12.)
        .child(heading("Find in book text", 24., t))
        .child(
            text_input(&p.query, type_::BODY)
                .key("book-text-query")
                .label("Words or phrase")
                .single_line()
                .placeholder("Search within books", t.text_secondary)
                .color(t.text)
                .fill(t.card)
                .border(1., t.card_border)
                .h(38.)
                .px(10.)
                .on_edit(|s: &mut State| &mut s.full_text.as_mut().unwrap().query),
        )
        .child(
            row()
                .gap(8.)
                .child(button(
                    "book-text-go",
                    "Search",
                    t,
                    ready && !p.query.text.trim().is_empty(),
                    |s, _| s.find_book_text(),
                ))
                .child(button(
                    "book-text-stem",
                    if p.stemming {
                        "Word forms: on"
                    } else {
                        "Word forms: off"
                    },
                    t,
                    ready,
                    |s, _| {
                        if let Some(p) = &mut s.full_text {
                            p.stemming = !p.stemming;
                            p.result = None;
                        }
                    },
                ))
                .child(button(
                    "book-text-close",
                    "Back to library",
                    t,
                    ready,
                    |s, _| s.full_text = None,
                )),
        );
    if s.busy {
        panel = panel.child(muted(&s.message, t));
    }
    if let Some(results) = &p.result {
        let n = results.hits.len();
        let status = if results.unreadable == 0 {
            format!("{n} matching formats")
        } else {
            format!(
                "{n} matching formats · {} unreadable formats",
                results.unreadable
            )
        };
        panel = panel.child(muted(status, t));
        let mut list = col().gap(8.).grow(1.).scroll(ScrollSpec {
            stick_bottom: false,
        });
        for hit in results.hits.iter().skip(25 * p.page).take(25) {
            let id = hit.book_id;
            let title = s
                .library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == id))
                .map(|b| b.title.as_str())
                .unwrap_or_default();
            list = list
                .child(button(
                    &format!("text-hit-{id}-{}", hit.format),
                    &format!("{title} · {}", hit.format),
                    t,
                    ready,
                    move |s, _| {
                        s.full_text = None;
                        s.query = TextEdit::new("");
                        s.selected = Some(id);
                        s.filter();
                    },
                ))
                .child(muted(
                    hit.snippet.split_whitespace().collect::<Vec<_>>().join(" "),
                    t,
                ));
        }
        panel = panel.child(list);
        if n > 25 {
            panel = panel.child(
                row()
                    .gap(8.)
                    .child(button(
                        "book-text-prev",
                        "Previous",
                        t,
                        ready && p.page > 0,
                        |s, _| {
                            if let Some(p) = &mut s.full_text {
                                p.page -= 1
                            }
                        },
                    ))
                    .child(button(
                        "book-text-next",
                        "Next",
                        t,
                        ready && (p.page + 1) * 25 < n,
                        |s, _| {
                            if let Some(p) = &mut s.full_text {
                                p.page += 1
                            }
                        },
                    )),
            );
        }
        if !s.busy && !s.message.is_empty() && s.message != format!("{n} matching formats") {
            panel = panel.child(muted(&s.message, t));
        }
    } else if !s.busy {
        panel = panel.child(muted(
            if s.message.is_empty() {
                "Searches the text of your books. Use double quotes for an exact phrase."
            } else {
                &s.message
            },
            t,
        ));
    }
    panel
}
