use crate::{
    PAGE_SIZE, State, dialog,
    theme::{self, Palette},
};
use rune::{Color, Cx, El, ScrollSpec, col, el, row, text, tok::TextStyle};

pub(crate) use crate::theme::{
    badge, button, card, chip_button, danger_button, display, divider, elevated_card, field_label,
    filled_button, heading, headline, multiline_field, muted, nav_button, section, sidebar_item,
    status_banner, subtle_divider, surface_card, text_field, title_sm, tonal_button, top_bar,
    v_divider,
};

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = theme::palette(cx.system_dark());
    if let Some(pane) = &s.full_text {
        return crate::full_text::view(s, pane, p);
    }
    if let Some(edit) = &s.export_editor {
        return crate::export_settings::view(edit, p);
    }
    if let Some(batch) = &s.duplicate_review {
        return crate::duplicates::view(s, batch, p);
    }
    if let Some(editor) = &s.mail_editor {
        return crate::mail::editor(s, editor, p);
    }
    if !s.tools_visible
        && !s.devices.visible
        && let Some(editor) = &s.editor
    {
        return crate::metadata::view(s, editor, p);
    }
    let ready = !s.busy;
    let in_library = !s.tools_visible && !s.devices.visible;

    let brand = row()
        .center_y()
        .gap(8.)
        .child(
            row()
                .w(28.)
                .h(28.)
                .radius(8.)
                .fill(p.primary)
                .center()
                .child(
                    text("C")
                        .font(TextStyle::new(15., 700.))
                        .color(p.on_primary),
                ),
        )
        .child(heading("Calibre", 18., p));

    let nav_group = row()
        .center_y()
        .gap(2.)
        .padding(3.)
        .radius(20.)
        .fill(p.surface_container)
        .border(1., p.outline_variant.alpha(0.6))
        .child(nav_button(
            "library",
            "Library",
            in_library,
            p,
            ready,
            |s, _| {
                s.tools_visible = false;
                s.devices.visible = false;
                s.protected.visible = false;
            },
        ))
        .child(nav_button(
            "devices",
            "Devices",
            s.devices.visible,
            p,
            ready,
            |s, _| {
                s.tools_visible = false;
                s.protected.visible = false;
                s.show_devices();
            },
        ))
        .child(nav_button(
            "all-tools",
            "Library tools",
            s.tools_visible,
            p,
            ready,
            |s, _| {
                s.protected.visible = false;
                s.open_tools();
            },
        ));

    let mut bar = row()
        .w_full()
        .center_y()
        .gap(12.)
        .child(brand)
        .child(v_divider(p))
        .child(nav_group);

    if let Some(lib) = &s.library {
        let name = lib.root.file_name().unwrap_or_default().to_string_lossy();
        let total = lib.books.len();
        let count_label = if total == 1 {
            "1 book".to_string()
        } else {
            format!("{total} books")
        };
        bar = bar.child(v_divider(p)).child(
            row()
                .center_y()
                .gap(8.)
                .grow(1.)
                .min_w(0.)
                .child(
                    text(name.into_owned())
                        .font(TextStyle::new(14., 620.))
                        .color(p.on_surface)
                        .truncate(),
                )
                .child(badge(
                    count_label,
                    p.secondary_container,
                    p.on_secondary_container,
                ))
                .child(button("open", "Switch", p, ready, |s, tx| {
                    s.open(tx, false)
                })),
        );
        if in_library && !s.protected.visible {
            bar = bar
                .child(filled_button("add", "Add books", p, ready, |_, tx| {
                    tx.open_files(
                        dialog("Add books to the library"),
                        |s: &mut State, result, _| {
                            if let Some(files) = s.picked(result) {
                                s.import(files)
                            }
                        },
                    );
                }))
                .child(tonal_button(
                    "purchased",
                    "Import purchased",
                    p,
                    ready,
                    |s, _| s.open_protected(),
                ))
                .child(button("refresh", "Refresh", p, ready, |s, _| s.refresh()));
        }
    } else {
        bar = bar.child(el().grow(1.));
    }

    let workspace = if s.tools_visible {
        col()
            .key("pane-tools")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::tools::view(s, p))
    } else if s.devices.visible {
        col()
            .key("pane-devices")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::device::view(s, p))
    } else if s.protected.visible && s.library.is_some() {
        col()
            .key("pane-protected")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .fill(p.surface)
            .child(crate::protected::view(s, p))
    } else if s.library.is_some() {
        row()
            .key("pane-library")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .padding(16.)
            .gap(16.)
            .fill(p.surface)
            .child(catalogue(s, p))
            .child(details(s, p))
    } else {
        col()
            .key("pane-welcome")
            .grow(1.)
            .w_full()
            .padding(24.)
            .fill(p.surface)
            .center()
            .child(
                elevated_card(p)
                    .w(500.)
                    .center()
                    .padding(36.)
                    .gap(14.)
                    .child(
                        row()
                            .w(52.)
                            .h(52.)
                            .radius(14.)
                            .fill(p.primary_container)
                            .center()
                            .child(
                                text("C")
                                    .font(TextStyle::new(26., 700.))
                                    .color(p.on_primary_container),
                            ),
                    )
                    .child(display("Welcome to Calibre", p))
                    .child(
                        muted(
                            "Open an existing calibre library folder containing metadata.db, or create a fresh library to start organizing your books.",
                            p,
                        )
                        .w_full()
                        .align(rune::Align::Center),
                    )
                    .child(
                        row()
                            .gap(10.)
                            .pt(8.)
                            .child(filled_button("open", "Open library", p, ready, |s, tx| {
                                s.open(tx, false)
                            }))
                            .child(tonal_button("new", "Create library", p, ready, |s, tx| {
                                s.open(tx, true)
                            })),
                    ),
            )
    };

    let mut root = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(p.surface)
        .child(top_bar(bar, p))
        .child(workspace);

    if !s.message.is_empty() {
        root = root.child(
            row()
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.busy, p)),
        );
    }
    root
}

fn catalogue(s: &State, p: Palette) -> El {
    let lib = s.library.as_ref().unwrap();
    let mut list = col()
        .key(format!("books-{}", s.page))
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    let page_items: Vec<usize> = s
        .matches
        .iter()
        .copied()
        .skip(s.page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .collect();

    for (idx, i) in page_items.iter().copied().enumerate() {
        let book = &lib.books[i];
        let id = book.id;
        let chosen = s.selected == Some(id);
        let title_color = if chosen {
            p.on_primary_container
        } else {
            p.on_surface
        };
        let sub_color = if chosen {
            p.on_primary_container.alpha(0.82)
        } else {
            p.on_surface_variant
        };
        let author_line = if book.authors.is_empty() {
            "Unknown author".to_string()
        } else {
            book.authors.join(" & ")
        };
        let mut title_block = col()
            .grow(1.)
            .min_w(0.)
            .gap(2.)
            .child(
                text(&book.title)
                    .font(TextStyle::new(14., if chosen { 640. } else { 580. }))
                    .color(title_color)
                    .truncate(),
            )
            .child(
                text(author_line)
                    .font(TextStyle::new(12., 430.))
                    .color(sub_color)
                    .truncate(),
            );
        if s.devices.sync_marks.contains(&id) {
            title_block = title_block.child(row().pt(2.).child(badge(
                "Reading status updated",
                p.tertiary_container,
                p.on_tertiary_container,
            )));
        }

        let series_text = book.series.as_deref().unwrap_or("—");
        let series_cell = row().w(168.).min_w(0.).center_y().child(
            text(series_text)
                .font(TextStyle::new(12.5, 450.))
                .color(if book.series.is_some() {
                    sub_color
                } else {
                    sub_color.alpha(0.45)
                })
                .truncate(),
        );

        let mut format_cell = row().w(80.).center_y().child(el().grow(1.));
        if let Some(first_fmt) = book.formats.first() {
            let label = if book.formats.len() > 1 {
                format!("{} +{}", first_fmt.name, book.formats.len() - 1)
            } else {
                first_fmt.name.clone()
            };
            format_cell = format_cell.child(badge(
                label,
                if chosen {
                    p.primary.alpha(0.18)
                } else {
                    p.surface_container_high
                },
                if chosen {
                    p.on_primary_container
                } else {
                    p.on_surface_variant
                },
            ));
        }

        let accent = el().w(3.).h(30.).radius(2.).fill(if chosen {
            p.primary
        } else {
            Color::TRANSPARENT
        });

        let item = row()
            .key(format!("book-{id}"))
            .role("button")
            .label(book.title.clone())
            .focusable(true)
            .focus_highlight(p.primary)
            .w_full()
            .center_y()
            .px(12.)
            .py(9.)
            .gap(12.)
            .fill(if chosen {
                p.primary_container
            } else {
                Color::TRANSPARENT
            })
            .hover(if chosen {
                p.primary_container
            } else {
                p.surface_container_low
            })
            .child(accent)
            .child(title_block)
            .child(series_cell)
            .child(format_cell)
            .on_press(move |s: &mut State| {
                if !s.busy {
                    s.select(Some(id))
                }
            });

        list = list.child(item);
        if idx + 1 < page_items.len() {
            list = list.child(subtle_divider(p));
        }
    }

    if s.matches.is_empty() {
        list = list.child(
            col()
                .w_full()
                .grow(1.)
                .center()
                .padding(36.)
                .gap(6.)
                .child(title_sm(
                    if lib.books.is_empty() {
                        "Your library is empty"
                    } else {
                        "No matching books"
                    },
                    p,
                ))
                .child(
                    muted(
                        if lib.books.is_empty() {
                            "Choose Add books or Import purchased in the top bar to bring ebooks into this library."
                        } else {
                            "Try broadening your search query or clearing filters."
                        },
                        p,
                    )
                    .align(rune::Align::Center),
                ),
        );
    }

    let from = if s.matches.is_empty() {
        0
    } else {
        s.page * PAGE_SIZE + 1
    };
    let to = ((s.page + 1) * PAGE_SIZE).min(s.matches.len());

    let filter_bar = row()
        .w_full()
        .center_y()
        .px(14.)
        .py(10.)
        .gap(8.)
        .fill(p.surface_container_low)
        .child(
            text_field(
                &s.query,
                "search",
                "Filter books",
                "Search title, author, tag, series, or format…",
                p,
                true,
                |s: &mut State| &mut s.query,
            )
            .grow(1.)
            .min_w(0.)
            .on_input_change(|s: &mut State, _| s.filter()),
        )
        .child(button(
            "sort-library",
            [
                "Sort: Title",
                "Sort: Author",
                "Sort: Series",
                "Sort: Date added",
            ][s.order],
            p,
            !s.busy,
            |s, _| {
                s.order = (s.order + 1) % 4;
                s.filter();
            },
        ))
        .child(tonal_button(
            "find-book-text",
            "Find in book text",
            p,
            !s.busy,
            |s, _| {
                s.full_text = Some(Default::default());
                s.message.clear();
            },
        ));

    let column_header = row()
        .w_full()
        .center_y()
        .px(12.)
        .py(7.)
        .gap(12.)
        .fill(p.surface_container_low)
        .child(el().w(3.))
        .child(section("Title & Author", p).grow(1.))
        .child(row().w(168.).child(section("Series", p)))
        .child(
            row()
                .w(80.)
                .child(el().grow(1.))
                .child(section("Format", p)),
        );

    let footer = row()
        .w_full()
        .center_y()
        .px(14.)
        .py(8.)
        .gap(6.)
        .fill(p.surface_container_low)
        .child(
            muted(
                format!("Showing {from}–{to} of {} books", s.matches.len()),
                p,
            )
            .grow(1.),
        )
        .child(button(
            "prev",
            "Previous",
            p,
            !s.busy && s.page > 0,
            |s, _| s.change_page(s.page.saturating_sub(1)),
        ))
        .child(button(
            "next",
            "Next",
            p,
            !s.busy && to < s.matches.len(),
            |s, _| s.change_page(s.page + 1),
        ));

    surface_card(p)
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .child(filter_bar)
        .child(subtle_divider(p))
        .child(column_header)
        .child(subtle_divider(p))
        .child(list)
        .child(subtle_divider(p))
        .child(footer)
}

fn details(s: &State, p: Palette) -> El {
    if s.attachments.is_some() {
        return crate::attachments::view(s, p);
    }
    let panel = col()
        .key("details")
        .w(368.)
        .min_h(0.)
        .padding(16.)
        .gap(12.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let Some(book) = s.book() else {
        return panel.center().child(
            muted(
                "Select a book from your library to view its formats, metadata, and actions.",
                p,
            )
            .align(rune::Align::Center),
        );
    };

    let cover_thumb = if let Some(cover) = &s.cover {
        col()
            .w(88.)
            .h(132.)
            .radius(8.)
            .fill(p.surface_container_highest)
            .border(1., p.outline_variant)
            .shadow(2., 8., p.shadow)
            .child(
                el().key("cover")
                    .role("img")
                    .label("Book cover")
                    .w(88.)
                    .h(132.)
                    .radius(8.)
                    .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit),
            )
    } else {
        col()
            .w(88.)
            .h(132.)
            .radius(8.)
            .fill(p.surface_container_high)
            .border(1., p.outline_variant)
            .center()
            .padding(8.)
            .child(
                text("No cover")
                    .font(TextStyle::new(11., 500.))
                    .color(p.on_surface_variant),
            )
    };

    let author_text = if book.authors.is_empty() {
        "Unknown author".to_string()
    } else {
        book.authors.join(" & ")
    };

    let mut hero_meta = col()
        .grow(1.)
        .min_w(0.)
        .gap(5.)
        .child(
            text(&book.title)
                .font(TextStyle::new(17.5, 650.))
                .color(p.on_surface)
                .wrap(),
        )
        .child(muted(author_text, p));

    if let Some(series) = &book.series {
        hero_meta = hero_meta.child(
            text(series)
                .font(TextStyle::new(12.5, 580.))
                .color(p.primary)
                .wrap(),
        );
    }
    if !book.tags.is_empty() {
        let mut tags = row().w_full().gap(4.).pt(2.).flex_wrap();
        for tag in book.tags.iter().take(6) {
            tags = tags.child(badge(tag, p.surface_container_high, p.on_surface_variant));
        }
        hero_meta = hero_meta.child(tags);
    }

    let mut panel = panel.child(row().w_full().gap(14.).child(cover_thumb).child(hero_meta));

    if !book.formats.is_empty() {
        panel = panel.child(
            row()
                .w_full()
                .gap(8.)
                .child(
                    filled_button("view-book", "View", p, !s.busy, |s, _| s.view_book()).grow(1.),
                )
                .child(
                    tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
                ),
        );

        panel = panel
            .child(subtle_divider(p))
            .child(section("Formats & conversion", p));
        let mut formats = row().w_full().gap(6.).flex_wrap();
        for (i, f) in book.formats.iter().enumerate() {
            formats = formats.child(chip_button(
                &format!("format-{i}"),
                &f.name,
                i == s.format,
                p,
                !s.busy,
                move |s, _| s.format = i,
            ));
        }
        let selected_fmt = book
            .formats
            .get(s.format)
            .map(|f| f.name.as_str())
            .unwrap_or_default();
        let convertible = calibre_formats::INPUT_FORMATS
            .iter()
            .any(|ext| ext.eq_ignore_ascii_case(selected_fmt));

        panel = panel.child(formats).child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    button(
                        "convert",
                        "Convert to file…",
                        p,
                        !s.busy && convertible,
                        |s, tx| s.convert(tx),
                    )
                    .grow(1.),
                )
                .child(
                    button(
                        "convert-library",
                        "Convert & add…",
                        p,
                        !s.busy && convertible,
                        |s, _| s.conversion_visible = !s.conversion_visible,
                    )
                    .grow(1.),
                ),
        );
        if !convertible && !selected_fmt.is_empty() {
            let note = if selected_fmt.eq_ignore_ascii_case("pdf") {
                "PDF conversion is excluded; View and device transfer work directly."
            } else {
                "This format cannot be converted."
            };
            panel = panel.child(muted(note, p));
        }
        if s.conversion_visible && convertible {
            let mut choices = row().w_full().gap(5.).flex_wrap();
            for &ext in calibre_formats::OUTPUT_FORMATS {
                if ext != "oeb"
                    && !book
                        .formats
                        .iter()
                        .any(|f| f.name.eq_ignore_ascii_case(ext))
                {
                    choices = choices.child(chip_button(
                        &format!("convert-{ext}"),
                        &ext.to_uppercase(),
                        false,
                        p,
                        !s.busy,
                        move |s, _| s.attach_conversion(ext),
                    ));
                }
            }
            panel = panel.child(
                surface_card(p)
                    .padding(12.)
                    .gap(8.)
                    .child(section("Choose target format", p))
                    .child(choices)
                    .child(subtle_divider(p))
                    .child(crate::conversion_settings::view(s, p))
                    .child(crate::epub_settings::view(s, p))
                    .child(crate::kepub_settings::view(s, p)),
            );
        }
    } else {
        panel = panel
            .child(
                row().w_full().child(
                    tonal_button("metadata", "Edit metadata & cover", p, !s.busy, |s, _| {
                        s.edit()
                    })
                    .grow(1.),
                ),
            )
            .child(muted("No ebook formats attached yet.", p));
    }

    panel = panel
        .child(subtle_divider(p))
        .child(section("Files & delivery", p));

    // Export row
    let mut export_row = row().w_full().gap(6.).child(
        button("save-to-disk", "Save to disk…", p, !s.busy, |s, tx| {
            s.save_to_disk(tx)
        })
        .grow(1.),
    );
    if !book.formats.is_empty() {
        export_row = export_row.child(
            button("export-copy", "Save a copy…", p, !s.busy, |s, tx| {
                s.export_copy(tx)
            })
            .grow(1.),
        );
    }
    panel = panel.child(export_row);

    // Format attachment / removal row
    if let Some(change) = &s.format_change {
        panel = panel
            .child(
                row().w_full().child(
                    button("attach-format", "Add format…", p, !s.busy, |s, tx| {
                        s.attach_format(tx)
                    })
                    .grow(1.),
                ),
            )
            .child(
                col()
                    .w_full()
                    .padding(12.)
                    .gap(8.)
                    .radius(10.)
                    .fill(p.error_container)
                    .border(1., p.error.alpha(0.35))
                    .child(
                        text(change.question())
                            .font(TextStyle::new(13., 560.))
                            .color(p.on_error_container)
                            .wrap(),
                    )
                    .child(
                        row()
                            .gap(6.)
                            .child(danger_button(
                                "format-confirm",
                                "Confirm",
                                p,
                                !s.busy,
                                true,
                                |s, _| s.finish_format_change(),
                            ))
                            .child(button("format-cancel", "Cancel", p, !s.busy, |s, _| {
                                s.format_change = None
                            })),
                    ),
            );
    } else {
        let mut fmt_row = row().w_full().gap(6.).child(
            button("attach-format", "Add format…", p, !s.busy, |s, tx| {
                s.attach_format(tx)
            })
            .grow(1.),
        );
        if let Some(format) = book.formats.get(s.format) {
            let fmt = format.name.clone();
            fmt_row = fmt_row.child(
                button("remove-format", "Remove format", p, !s.busy, move |s, _| {
                    if let (Some(root), Some(id)) = (s.root(), s.selected) {
                        s.format_change = Some(crate::attachments::FormatChange::Remove {
                            root,
                            id,
                            fmt: fmt.clone(),
                        });
                    }
                })
                .grow(1.),
            );
        }
        panel = panel.child(fmt_row);
    }

    // Data files + Email to reader
    if s.mail_settings.is_some() {
        panel = panel
            .child(
                row().w_full().child(
                    button("data-files", "Manage data files…", p, !s.busy, |s, _| {
                        s.open_attachments()
                    })
                    .grow(1.),
                ),
            )
            .child(crate::mail::controls(s, p));
    } else {
        panel = panel.child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    button("data-files", "Data files…", p, !s.busy, |s, _| {
                        s.open_attachments()
                    })
                    .grow(1.),
                )
                .child(crate::mail::controls(s, p).grow(1.)),
        );
    }

    panel = panel.child(subtle_divider(p));
    if s.confirming_removal {
        panel.child(
            col()
                .w_full()
                .padding(12.)
                .gap(8.)
                .radius(10.)
                .fill(p.error_container)
                .border(1., p.error.alpha(0.35))
                .child(
                    text(format!(
                        "Move “{}” and its formats to the library trash?",
                        book.title
                    ))
                    .font(TextStyle::new(13., 560.))
                    .color(p.on_error_container)
                    .wrap(),
                )
                .child(
                    row()
                        .gap(6.)
                        .child(danger_button(
                            "confirm-remove",
                            "Remove",
                            p,
                            !s.busy,
                            true,
                            |s, _| s.remove_book(),
                        ))
                        .child(button("cancel-remove", "Keep book", p, !s.busy, |s, _| {
                            s.confirming_removal = false
                        })),
                ),
        )
    } else {
        panel.child(row().child(danger_button(
            "remove",
            "Remove from library…",
            p,
            !s.busy,
            false,
            |s, _| s.confirming_removal = true,
        )))
    }
}
