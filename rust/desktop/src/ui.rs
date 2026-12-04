use crate::{PAGE_SIZE, State, dialog};
use rune::{
    Color, Cx, El, ScrollSpec, Tx, col, el, row, text, text_input,
    tok::{self, TextStyle, Theme, type_},
};

pub(crate) fn heading(value: impl Into<String>, size: f32, t: Theme) -> El {
    text(value.into())
        .font(TextStyle::new(size, 620.))
        .color(t.text)
}

pub(crate) fn muted(value: impl Into<String>, t: Theme) -> El {
    text(value.into()).font(type_::BODY).color(t.text_secondary)
}

pub(crate) fn button(
    key: &str,
    label: &str,
    t: Theme,
    enabled: bool,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let item = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(32.)
        .px(11.)
        .center()
        .radius(6.)
        .fill(t.card)
        .border(1., t.card_border)
        .child(text(label.to_owned()).font(type_::LABEL).color(t.text));
    if enabled {
        item.hover(t.hover).on_press_tx(action)
    } else {
        item.disabled(true).opacity(0.5)
    }
}

pub(crate) fn section(value: &str, t: Theme) -> El {
    text(value.to_string())
        .font(type_::SECTION)
        .color(t.text_secondary)
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    if !s.bookstores.visible
        && !s.devices.visible
        && let Some(editor) = &s.editor
    {
        return crate::metadata::view(s, editor, t);
    }
    let ready = !s.busy;
    let mut toolbar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(heading("calibre", 24., t))
        .child(el().w(12.))
        .child(button("library", "Library", t, ready, |s, _| {
            s.bookstores.visible = false;
            s.devices.visible = false
        }))
        .child(button("devices", "Devices", t, ready, |s, _| {
            s.bookstores.visible = false;
            s.show_devices()
        }))
        .child(button("bookstores", "Bookstores", t, ready, |s, _| {
            s.show_bookstores()
        }))
        .child(el().grow(1.));
    if s.library.is_some() {
        toolbar = toolbar.child(button("open", "Switch library", t, ready, |s, tx| {
            s.open(tx, false)
        }));
    }
    toolbar = toolbar.child(button("all-tools", "Library tools", t, ready, |s, _| {
        s.full_calibre()
    }));
    let content = if s.bookstores.visible {
        crate::bookstores::view(s, t)
    } else if s.devices.visible {
        devices(s, t)
    } else if let Some(lib) = &s.library {
        let name = lib.root.file_name().unwrap_or_default().to_string_lossy();
        col()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .gap(12.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(heading(name, 26., t).truncate().grow(1.))
                    .child(button("add", "Add books", t, ready, |_, tx| {
                        tx.open_files(
                            dialog("Add books to the library"),
                            |s: &mut State, result, _| {
                                if let Some(files) = s.picked(result) {
                                    s.import(files)
                                }
                            },
                        );
                    }))
                    .child(button("refresh", "Refresh", t, ready, |s, _| s.refresh())),
            )
            .child(
                row()
                    .w_full()
                    .grow(1.)
                    .min_h(0.)
                    .gap(16.)
                    .child(catalogue(s, t))
                    .child(details(s, t)),
            )
    } else {
        col()
            .grow(1.)
            .w_full()
            .center()
            .gap(18.)
            .child(heading("Open your library", 30., t))
            .child(muted(
                "Choose the folder that contains your calibre metadata.db.",
                t,
            ))
            .child(
                row()
                    .gap(8.)
                    .child(button("open", "Open library", t, ready, |s, tx| {
                        s.open(tx, false)
                    }))
                    .child(button("new", "Create library", t, ready, |s, tx| {
                        s.open(tx, true)
                    })),
            )
    };
    let mut root = col()
        .key("window")
        .w_full()
        .h_full()
        .padding(20.)
        .gap(16.)
        .fill(t.bg)
        .child(toolbar)
        .child(el().h(1.).w_full().fill(t.separator))
        .child(content);
    if !s.message.is_empty() {
        root = root.child(
            col()
                .key("status")
                .role("status")
                .w_full()
                .max_h(82.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(muted(&s.message, t)),
        );
    }
    root
}

fn catalogue(s: &State, t: Theme) -> El {
    let lib = s.library.as_ref().unwrap();
    let mut list = col()
        .key(format!("books-{}", s.page))
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(2.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for &i in s.matches.iter().skip(s.page * PAGE_SIZE).take(PAGE_SIZE) {
        let book = &lib.books[i];
        let id = book.id;
        let chosen = s.selected == Some(id);
        let item = col()
            .key(format!("book-{id}"))
            .role("button")
            .label(book.title.clone())
            .focusable(true)
            .w_full()
            .px(12.)
            .py(7.)
            .gap(2.)
            .radius(5.)
            .fill(if chosen {
                t.control_off
            } else {
                Color::TRANSPARENT
            })
            .hover(t.hover)
            .child(heading(&book.title, 14., t).truncate())
            .child(muted(book.authors.join(" & "), t).truncate());
        list = list.child(item.on_press(move |s: &mut State| {
            if !s.busy {
                s.select(Some(id))
            }
        }));
    }
    if s.matches.is_empty() {
        list = list.child(
            muted(
                if lib.books.is_empty() {
                    "Your library is empty."
                } else {
                    "No matching books."
                },
                t,
            )
            .padding(12.),
        );
    }
    let from = if s.matches.is_empty() {
        0
    } else {
        s.page * PAGE_SIZE + 1
    };
    let to = ((s.page + 1) * PAGE_SIZE).min(s.matches.len());
    col()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .gap(8.)
        .child(
            text_input(&s.query, type_::BODY)
                .key("search")
                .label("Filter books")
                .single_line()
                .placeholder(
                    "Filter by title, author, tag, series or format",
                    t.text_secondary,
                )
                .color(t.text)
                .w_full()
                .h(38.)
                .px(12.)
                .radius(6.)
                .fill(t.card)
                .border(1., t.card_border)
                .on_edit(|s: &mut State| &mut s.query)
                .on_input_change(|s: &mut State, _| s.filter()),
        )
        .child(list)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(5.)
                .child(muted(format!("{from}–{to} of {} books", s.matches.len()), t).grow(1.))
                .child(button(
                    "prev",
                    "Previous",
                    t,
                    !s.busy && s.page > 0,
                    |s, _| s.change_page(s.page.saturating_sub(1)),
                ))
                .child(button(
                    "next",
                    "Next",
                    t,
                    !s.busy && to < s.matches.len(),
                    |s, _| s.change_page(s.page + 1),
                )),
        )
}

fn details(s: &State, t: Theme) -> El {
    let panel = col()
        .key("details")
        .w(290.)
        .min_h(0.)
        .padding(15.)
        .gap(9.)
        .radius(8.)
        .fill(t.card)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let Some(book) = s.book() else {
        return panel.child(muted("Select a book to see its details.", t));
    };
    let mut panel = panel;
    if let Some(cover) = &s.cover {
        panel = panel.child(
            el().key("cover")
                .role("img")
                .label("Book cover")
                .w_full()
                .h(165.)
                .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit),
        );
    }
    panel = panel
        .child(heading(&book.title, 20., t))
        .child(muted(book.authors.join(" & "), t));
    if let Some(series) = &book.series {
        panel = panel.child(section("Series", t)).child(muted(series, t));
    }
    if !book.tags.is_empty() {
        panel = panel
            .child(section("Tags", t))
            .child(muted(book.tags.join(", "), t));
    }
    if !book.formats.is_empty() {
        panel = panel.child(section("Format", t));
        let mut formats = row().w_full().gap(4.).flex_wrap();
        for (i, f) in book.formats.iter().enumerate() {
            let mut item = button(&format!("format-{i}"), &f.name, t, !s.busy, move |s, _| {
                s.format = i
            });
            if i == s.format {
                item = item.border(1., t.text_secondary);
            }
            formats = formats.child(item);
        }
        panel = panel.child(formats).child(button(
            "convert",
            "Convert to file…",
            t,
            !s.busy,
            |s, tx| s.convert(tx),
        ));
    } else {
        panel = panel.child(muted("No ebook formats attached.", t));
    }
    panel = panel.child(button(
        "metadata",
        "Edit metadata and cover",
        t,
        !s.busy,
        |s, _| s.edit(),
    ));
    if !book.formats.is_empty() {
        panel = panel.child(button(
            "export-copy",
            "Save a copy…",
            t,
            !s.busy,
            |s, tx| s.export_copy(tx),
        ));
    }
    if s.confirming_removal {
        panel
            .child(muted(
                format!("Remove “{}” and its formats from this library?", book.title),
                t,
            ))
            .child(
                row()
                    .gap(4.)
                    .child(button("confirm-remove", "Remove", t, !s.busy, |s, _| {
                        s.remove_book()
                    }))
                    .child(button("cancel-remove", "Keep book", t, !s.busy, |s, _| {
                        s.confirming_removal = false
                    })),
            )
    } else {
        panel.child(button(
            "remove",
            "Remove from library…",
            t,
            !s.busy,
            |s, _| s.confirming_removal = true,
        ))
    }
}

fn devices(s: &State, t: Theme) -> El {
    let mut page = col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(12.)
        .child(heading("Devices", 26., t))
        .child(
            row()
                .gap(8.)
                .child(button(
                    "physical",
                    "Open device manager",
                    t,
                    !s.busy,
                    |s, _| s.full_calibre(),
                ))
                .child(button(
                    "connect-folder",
                    "Connect folder",
                    t,
                    !s.busy,
                    |s, tx| s.open_device_folder(tx),
                )),
        )
        .child(muted(
            "Manage USB, MTP and wireless readers in calibre’s device manager.",
            t,
        ));
    page = page.child(button(
        "wireless-device",
        "Wireless device connection",
        t,
        !s.busy,
        |s, _| s.tools_action("rune-wireless"),
    ));
    if let Some(folder) = &s.devices.folder {
        page = page
            .child(heading(folder.display().to_string(), 15., t).truncate())
            .child(muted(
                format!("{} books on device", s.devices.books.len()),
                t,
            ));
        if let Some(book) = s.book() {
            page = page.child(button(
                "send",
                &format!("Send “{}”", book.title),
                t,
                !s.busy,
                |s, _| s.send_book(),
            ));
        }
    }
    let mut list = col().grow(1.).min_h(0.).gap(5.).scroll(ScrollSpec {
        stick_bottom: false,
    });
    for book in &s.devices.books {
        list = list.child(muted(format!("{} · {}", book.title, book.path), t));
    }
    list = list.child(heading(
        format!("Built-in device drivers ({})", s.devices.drivers.len()),
        16.,
        t,
    ));
    for d in &s.devices.drivers {
        let suffix = if d.enabled { "" } else { " · disabled" };
        list = list.child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(d.name.clone())
                        .font(type_::BODY)
                        .color(t.text)
                        .grow(1.),
                )
                .child(muted(format!("{}{suffix}", d.transport), t)),
        );
    }
    page.child(list)
}
