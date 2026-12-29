//! Book Details sidebar hero, metadata, format conversion, and extra files views.
use super::{
    format_custom_display_value, format_file_size, format_rating_stars, format_series_label,
    strip_html_description,
};
use crate::{
    State,
    theme::{
        self, BadgeTone, Palette, badge, button, danger_button, filled_button, heading, muted,
        section, tonal_button,
    },
};
use rune::{El, ScrollSpec, col, el, row, text, tok::TextStyle};
use rune_kit::{ControlSize, Divider, IconButton, IconButtonVariant, Link, LinkVariant, ScrollBar};

fn details_hero(s: &State, book: &crate::Book, p: Palette) -> El {
    let kit = theme::kit_ref(p);
    let cover_thumb = if let Some(cover) = &s.cover {
        // Fit the frame to the jacket, keeping a usable target for unusual aspect ratios.
        let [w, h] = s.cover_natural_size;
        let scale = (88. / w).min(132. / h);
        let width = (w * scale).round().max(44.);
        let height = (h * scale).round().max(44.);
        IconButton::from_el(
            el().key("cover")
                .size(width, height)
                .radius(8.)
                .pixels_fit(cover.pixels(), rune::SurfaceFit::Fit),
        )
        .variant(IconButtonVariant::Ghost)
        .size_px(width, height)
        .disabled(s.busy)
        .label("Preview cover full size")
        .on_press(|s: &mut State| s.open_cover_lightbox())
        .build(kit)
        .key("cover-preview-trigger")
        .radius(8.)
        .fill(p.surface_container_highest)
        .border(1., p.outline_variant)
        .shadow(2., 8., p.shadow)
    } else {
        col()
            .key("cover-placeholder")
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

    let mut hero_meta = col()
        .key("detail-hero-meta")
        .grow(1.)
        .min_w(0.)
        .items_start()
        .gap(4.)
        .child(
            heading(&book.title, 18., p)
                .wrap()
                .min_w(0.)
                .wrap_anywhere(),
        );

    let mut meta_links = col()
        .key("detail-meta-links")
        .w_full()
        .items_start()
        .gap(2.);
    if book.authors.is_empty() {
        meta_links = meta_links.child(muted("Unknown author", p).key("detail-author-empty"));
    } else {
        let mut authors_row = row().key("detail-authors-row").w_full().gap(8.).flex_wrap();
        for (i, author) in book.authors.iter().enumerate() {
            let a = author.clone();
            authors_row = authors_row.child(
                Link::new(author)
                    .variant(LinkVariant::Muted)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(author)
                    .a11y_label(format!("Filter by author {author}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("authors", &a);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key(format!("detail-author-{i}")),
            );
        }
        meta_links = meta_links.child(authors_row);
    }

    if let (Some(series_raw), Some(series_label)) = (&book.series, format_series_label(book)) {
        let sr = series_raw.clone();
        meta_links = meta_links.child(
            row().key("detail-series-row").w_full().child(
                Link::new(&series_label)
                    .variant(LinkVariant::Accent)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(&series_label)
                    .a11y_label(format!("Filter by series {series_raw}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("series", &sr);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key("detail-series"),
            ),
        );
    }
    if let Some(pub_name) = book.extra.get("publisher").and_then(|v| v.first()) {
        let pn = pub_name.clone();
        meta_links = meta_links.child(
            row().key("detail-publisher-row").w_full().child(
                Link::new(pub_name)
                    .variant(LinkVariant::Muted)
                    .control_size(ControlSize::Small)
                    .truncate()
                    .help(pub_name)
                    .a11y_label(format!("Filter by publisher {pub_name}"))
                    .aria_disabled(s.busy)
                    .on_press(move |s: &mut State| {
                        if !s.busy {
                            s.filter_by_field("publisher", &pn);
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key("detail-publisher"),
            ),
        );
    }
    hero_meta = hero_meta.child(meta_links);
    if let Some(stars) = format_rating_stars(book) {
        hero_meta = hero_meta.child(
            text(stars)
                .key("detail-rating")
                .font(TextStyle::new(13., 600.))
                .color(p.primary),
        );
    }
    if !book.tags.is_empty() {
        let mut tags = row()
            .key("detail-tags-row")
            .w_full()
            .gap(4.)
            .pt(4.)
            .flex_wrap();
        let limit = if s.details_tags_expanded {
            book.tags.len()
        } else {
            8
        };
        for (i, tag) in book.tags.iter().take(limit).enumerate() {
            let t = tag.clone();
            tags = tags.child(
                crate::theme::value_button(tag)
                    .variant(rune_kit::ButtonVariant::Neutral)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State| s.filter_by_field("tags", &t))
                    .build(kit)
                    .max_w_full()
                    .key(format!("detail-tag-{i}"))
                    .label(format!("Filter by tag {tag}")),
            );
        }
        if book.tags.len() > 8 {
            let more_label = if s.details_tags_expanded {
                "Show fewer".to_owned()
            } else {
                format!("+{} more", book.tags.len() - 8)
            };
            tags = tags.child(
                rune_kit::Button::new(&more_label)
                    .variant(rune_kit::ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.details_tags_expanded = !s.details_tags_expanded)
                    .build(kit)
                    .key("detail-tags-toggle"),
            );
        }
        hero_meta = hero_meta.child(tags);
    }

    row().w_full().gap(12.).child(cover_thumb).child(hero_meta)
}

fn details_metadata_section(
    s: &State,
    lib: &crate::Library,
    book: &crate::Book,
    p: Palette,
) -> Option<El> {
    let kit = theme::kit_ref(p);
    let mut info_rows = Vec::<(String, String)>::new();
    if let Some(pd) = book
        .extra
        .get("pubdate")
        .and_then(|v| v.first())
        .map(|s| bindery_catalogue::display_date(s))
        .filter(|s| !s.is_empty())
    {
        info_rows.push(("Published".into(), pd));
    }
    if let Some(added) = book
        .extra
        .get("date")
        .and_then(|v| v.first())
        .map(|s| bindery_catalogue::display_date(s))
        .filter(|s| !s.is_empty())
    {
        info_rows.push(("Added".into(), added));
    }
    if let Some(pages) = crate::catalogue::book_pages(book) {
        info_rows.push(("Pages".into(), pages.to_string()));
    }
    if let Some(bytes) = book
        .extra
        .get("size")
        .and_then(|v| v.first())
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
    {
        info_rows.push(("Size".into(), format_file_size(bytes)));
    }
    if let Some(langs) = book.extra.get("languages").filter(|v| !v.is_empty()) {
        info_rows.push(("Languages".into(), langs.join(", ")));
    }
    let raw_ids = book
        .extra
        .get("identifiers")
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut id_map = std::collections::BTreeMap::new();
    for entry in raw_ids {
        if let Some((scheme, val)) = entry.split_once(':') {
            let k = scheme.trim().to_ascii_lowercase();
            let v = val.trim();
            if !k.is_empty() && !v.is_empty() {
                id_map.insert(k, v.to_owned());
            }
        }
    }
    let id_urls = bindery_providers::urls_from_identifiers(&id_map);
    let linked_schemes: std::collections::BTreeSet<String> = id_urls
        .iter()
        .map(|(_, scheme, _)| scheme.clone())
        .collect();
    let plain_ids: Vec<&str> = raw_ids
        .iter()
        .filter(|entry| {
            entry
                .split_once(':')
                .map(|(k, _)| k.trim().to_ascii_lowercase())
                .is_none_or(|k| !linked_schemes.contains(&k))
        })
        .map(String::as_str)
        .collect();
    if id_urls.is_empty() && !plain_ids.is_empty() {
        info_rows.push(("Identifiers".into(), plain_ids.join(", ")));
    }
    for c in &lib.custom_columns {
        if let Some(vals) = book.extra.get(&c.key).filter(|v| !v.is_empty()) {
            let formatted = format_custom_display_value(c, vals, Some(&book.extra));
            if !formatted.is_empty() {
                info_rows.push((c.name.clone(), formatted));
            }
        }
    }
    let desc = book
        .extra
        .get("comments")
        .and_then(|v| v.first())
        .map(|raw| strip_html_description(raw))
        .filter(|s| !s.is_empty());

    if info_rows.is_empty() && id_urls.is_empty() && desc.is_none() {
        return None;
    }
    let mut meta_box = col()
        .key("detail-extra-meta")
        .w_full()
        .gap(8.)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Book details", p));
    if !info_rows.is_empty() {
        meta_box = meta_box.child(theme::metadata_list(info_rows, p).key("detail-meta-list"));
    }
    if !id_urls.is_empty() {
        let mut pills = row().w_full().min_w(0.).gap(4.).center_y().flex_wrap();
        for (idx, (name, id_type, url)) in id_urls.into_iter().enumerate() {
            let open_url = url.clone();
            let (label, tooltip) = match id_map.get(&id_type) {
                Some(val) if name.eq_ignore_ascii_case(&id_type) => {
                    (format!("{id_type}:{val}"), format!("Open {name}: {url}"))
                }
                Some(val) => (
                    format!("{name} ({id_type}:{val})"),
                    format!("Open {name}: {url}"),
                ),
                None => (name, url),
            };
            pills = pills.child(
                theme::value_button(label)
                    .variant(rune_kit::ButtonVariant::Outline)
                    .help(tooltip)
                    .disabled(s.busy)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        match crate::actions::open_external_url(&open_url, tx) {
                            Ok(()) => s.clear_message(),
                            Err(e) => s.set_error(e),
                        }
                    })
                    .build(kit)
                    .max_w_full()
                    .key(format!("detail-id-link-{idx}")),
            );
        }
        for (idx, raw) in plain_ids.into_iter().enumerate() {
            pills = pills.child(
                badge(raw, BadgeTone::Subtle, p)
                    .max_w_full()
                    .key(format!("detail-id-plain-{idx}")),
            );
        }
        meta_box = meta_box.child(
            col()
                .key("detail-identifiers")
                .w_full()
                .min_w(0.)
                .gap(4.)
                .child(muted("Identifiers", p))
                .child(pills),
        );
    }
    if let Some(text_body) = desc {
        let char_count = text_body.chars().count();
        let long = char_count > 240;
        let shown = if long && !s.details_description_expanded {
            let prefix: String = text_body.chars().take(240).collect();
            format!("{prefix}…")
        } else {
            text_body
        };
        meta_box = meta_box.child(
            text(shown)
                .key("detail-description")
                .font(TextStyle::new(12.5, 430.))
                .color(p.on_surface_variant)
                .wrap()
                .min_w(0.)
                .wrap_anywhere(),
        );
        if long {
            meta_box = meta_box.child(
                row().key("detail-desc-toggle").child(
                    rune_kit::Button::new(if s.details_description_expanded {
                        "Show less"
                    } else {
                        "Show full description"
                    })
                    .variant(rune_kit::ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        s.details_description_expanded = !s.details_description_expanded
                    })
                    .build(kit)
                    .key("toggle-detail-desc"),
                ),
            );
        }
    }
    Some(meta_box)
}

fn details_formats_section(
    s: &State,
    book: &crate::Book,
    p: Palette,
    overlays: &mut Vec<El>,
) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let mut items = vec![
        Divider::horizontal()
            .build(kit)
            .opacity(0.5)
            .key("detail-formats-divider"),
        section("Formats & conversion", p).key("detail-formats-section"),
    ];
    if !book.formats.is_empty() {
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        let fmt_labels: Vec<&str> = book.formats.iter().map(|f| f.name.as_str()).collect();
        let formats =
            row()
                .key("detail-formats-row")
                .w_full()
                .child(theme::segmented_control_scroll(
                    "detail-formats",
                    "Book format",
                    &fmt_labels,
                    fmt_idx,
                    p,
                    !s.busy,
                    |s, idx, _| {
                        s.format = idx;
                        if !s.selected_format_convertible() {
                            s.conversion_visible = false;
                            s.convert_target_combo.close();
                        }
                    },
                ));
        let selected_fmt = book
            .formats
            .get(fmt_idx)
            .map(|f| f.name.as_str())
            .unwrap_or_default();
        let convertible = crate::format_is_convertible(selected_fmt);

        items.push(formats);
        items.push(
            row()
                .key("detail-convert-row")
                .w_full()
                .gap(8.)
                .flex_wrap()
                .child(
                    button(
                        "convert-library",
                        "Convert & add…",
                        p,
                        !s.busy && convertible,
                        |s, _| {
                            s.conversion_visible = !s.conversion_visible;
                            if !s.conversion_visible {
                                s.convert_target_combo.close();
                            }
                        },
                    )
                    .grow(1.),
                )
                .child(
                    button(
                        "convert",
                        "Convert to file…",
                        p,
                        !s.busy && convertible,
                        |s, tx| s.convert(tx),
                    )
                    .grow(1.),
                ),
        );
        if !convertible && !selected_fmt.is_empty() {
            items.push(
                row()
                    .key("convert-disabled-note")
                    .child(muted("This format cannot be converted.", p)),
            );
        }
        if s.conversion_visible && convertible {
            let options: Vec<rune_kit::ComboboxOption> =
                ordered_output_formats(&s.tools.prefs.output_format)
                    .into_iter()
                    .map(|ext| {
                        let exists = book
                            .formats
                            .iter()
                            .any(|f| f.name.eq_ignore_ascii_case(ext));
                        let mut opt = rune_kit::ComboboxOption::new(ext, ext.to_uppercase());
                        if exists {
                            opt.detail = "Replaces existing".to_owned();
                        }
                        opt
                    })
                    .collect();
            let existing_formats: Vec<String> =
                book.formats.iter().map(|f| f.name.clone()).collect();
            let combo = theme::field_combobox(
                theme::FieldComboboxSpec {
                    key: "convert-target",
                    label: "Target format",
                    current_id: None,
                    current_label: None,
                    placeholder: "Choose target format…",
                    search_placeholder: format!("Search {} output formats…", options.len()),
                    width: None,
                    disabled: s.busy,
                    p,
                },
                &options,
                &s.convert_target_combo,
                |s: &mut State| &mut s.convert_target_combo,
                move |s: &mut State, picked: &str, _| {
                    if let Some(&ext) = bindery_formats::OUTPUT_FORMATS
                        .iter()
                        .find(|&&f| f.eq_ignore_ascii_case(picked))
                    {
                        let exists = existing_formats.iter().any(|f| f.eq_ignore_ascii_case(ext));
                        if exists {
                            s.request_conversion_replace(ext);
                        } else {
                            s.attach_conversion(ext);
                        }
                    }
                },
                overlays,
            )
            .w_full()
            .min_w(0.);
            items.push(
                theme::inset_panel(p)
                    .key("conversion-panel")
                    .child(section("Choose target format", p))
                    .child(combo)
                    .child(row().child(button(
                        "open-conversion-prefs",
                        "Conversion preferences…",
                        p,
                        !s.busy,
                        |s, _| s.open_conversion_preferences(),
                    ))),
            );
        }
    }

    if let Some(change) = &s.format_change {
        let confirm_label = match change {
            crate::attachments::FormatChange::Replace { .. } => "Replace format",
            crate::attachments::FormatChange::ConvertReplace { .. } => "Convert & replace",
            crate::attachments::FormatChange::Remove { .. } => "Move to trash",
        };
        items.push(
            col()
                .key("format-change-box")
                .w_full()
                .gap(8.)
                .child(
                    row().w_full().child(
                        button(
                            "attach-format",
                            "Add format…",
                            p,
                            !s.busy,
                            |s, tx: &mut rune::Tx| s.attach_format(tx),
                        )
                        .grow(1.),
                    ),
                )
                .child(theme::confirmation(
                    change.question(),
                    button("format-cancel", "Cancel", p, !s.busy, |s, _| {
                        s.format_change = None
                    }),
                    danger_button("format-confirm", confirm_label, p, !s.busy, true, |s, _| {
                        s.finish_format_change()
                    }),
                    p,
                )),
        );
    } else {
        let mut fmt_row = row()
            .key("format-actions-row")
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(
                button(
                    "attach-format",
                    "Add format…",
                    p,
                    !s.busy,
                    |s, tx: &mut rune::Tx| s.attach_format(tx),
                )
                .grow(1.),
            );
        let fmt_idx = s.format.min(book.formats.len().saturating_sub(1));
        if let Some(format) = book.formats.get(fmt_idx) {
            let fmt = format.name.clone();
            fmt_row = fmt_row.child(
                button(
                    "remove-format",
                    "Remove format…",
                    p,
                    !s.busy,
                    move |s, _| {
                        if let (Some(root), Some(id)) = (s.root(), s.selected) {
                            s.format_change = Some(crate::attachments::FormatChange::Remove {
                                root,
                                id,
                                fmt: fmt.clone(),
                            });
                        }
                    },
                )
                .grow(1.),
            );
        }
        items.push(fmt_row);
    }
    items
}

fn open_detail_more_menu(book_id: i64, has_formats: bool, s: &mut State, tx: &mut rune::Tx) {
    if s.busy {
        return;
    }
    let menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("export-copy", "Save single format copy…").enabled(has_formats))
        .item(rune::PopupItem::new("embed", "Update metadata inside files").enabled(has_formats))
        .item(rune::PopupItem::new("recount-pages", "Recount pages").enabled(has_formats))
        .separator()
        .item(rune::PopupItem::new("copy-lib", "Copy to another library…"))
        .item(rune::PopupItem::new("move-lib", "Move to another library…"))
        .separator()
        .item(rune::PopupItem::new("copy-meta", "Copy details"))
        .item(rune::PopupItem::new("attachments", "Attached files…"));
    tx.popup_menu(
        menu,
        "detail-more-actions",
        move |s: &mut State, picked, tx: &mut rune::Tx| {
            if s.busy {
                return;
            }
            match picked {
                Some("export-copy") => s.export_copy(tx),
                Some("embed") => s.embed_metadata_for(vec![book_id]),
                Some("recount-pages") => s.recount_pages_for(vec![book_id]),
                Some("copy-lib") => s.copy_books_to_library(tx, vec![book_id], false),
                Some("move-lib") => s.copy_books_to_library(tx, vec![book_id], true),
                Some("copy-meta") => s.copy_book_metadata(tx),
                Some("attachments") => s.open_attachments(),
                _ => {}
            }
        },
    );
}

fn details_files_section(s: &State, book: &crate::Book, p: Palette) -> Vec<El> {
    let kit = theme::kit_ref(p);
    let book_id = book.id;
    let has_formats = !book.formats.is_empty();
    vec![
        Divider::horizontal()
            .build(kit)
            .opacity(0.5)
            .key("detail-files-divider"),
        section("Files & export", p).key("detail-files-section"),
        row()
            .key("detail-files-row")
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(
                button(
                    "save-to-disk",
                    "Export book…",
                    p,
                    !s.busy && has_formats,
                    |s, tx| s.save_to_disk(tx),
                )
                .grow(1.),
            )
            .child(
                button(
                    "open-folder",
                    "Show in folder",
                    p,
                    !s.busy,
                    |s, tx: &mut rune::Tx| s.open_book_folder(tx),
                )
                .grow(1.),
            ),
        row().key("detail-more-row").w_full().child(
            button(
                "detail-more-actions",
                "More actions…",
                p,
                !s.busy,
                move |s, tx| open_detail_more_menu(book_id, has_formats, s, tx),
            )
            .grow(1.),
        ),
    ]
}

pub(super) fn details(s: &State, lib: &crate::Library, p: Palette, overlays: &mut Vec<El>) -> El {
    let kit = theme::kit_ref(p);
    let wrap_sidebar = |inner: El| {
        col()
            .w_full()
            .h_full()
            .grow(1.)
            .min_w(0.)
            .min_h(0.)
            .pl(8.)
            .child(
                col()
                    .w_full()
                    .h_full()
                    .grow(1.)
                    .min_w(0.)
                    .min_h(0.)
                    .radius(14.)
                    .fill(p.surface_container_low)
                    .border(1., p.outline_variant)
                    .child(inner),
            )
    };
    if let Some(pane) = &s.attachments {
        return wrap_sidebar(crate::attachments::view(s, pane, p));
    }
    let outer_panel = col()
        .key("details")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(16.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let Some(book) = s.book() else {
        return wrap_sidebar(
            outer_panel
                .center()
                .child(muted("Select a book to view its details.", p).align(rune::Align::Center))
                .scroll_bar(kit),
        );
    };
    let book_id = book.id;
    let ann_count = book.extra.get("annotations").map_or(0, Vec::len);
    let ann_label = if ann_count > 0 {
        format!("Annotations ({ann_count})")
    } else {
        "Annotations".to_owned()
    };
    let mut panel = col()
        .w_full()
        .gap(8.)
        .shrink_by(0.)
        .child(details_hero(s, book, p));

    let has_formats = !book.formats.is_empty();
    if has_formats {
        panel = panel.child(
            row()
                .key("detail-primary-actions")
                .w_full()
                .gap(8.)
                .child(
                    filled_button("view-book", "Open", p, !s.busy, |s, tx| s.view_book(tx))
                        .grow(1.),
                )
                .child(
                    tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
                ),
        );
    } else {
        panel = panel
            .child(row().key("detail-primary-actions").w_full().child(
                tonal_button("metadata", "Edit metadata", p, !s.busy, |s, _| s.edit()).grow(1.),
            ))
            .child(muted("No ebook formats attached yet.", p).key("detail-no-formats-note"));
    }
    if let Some(dev_name) = s.devices.connected_label() {
        let on_dev = s.on_device_book_ids.contains(&book.id);
        let send_label = if on_dev {
            format!("Re-send to {dev_name}")
        } else {
            format!("Send to {dev_name}")
        };
        panel = panel.child(
            row().key("detail-send-device-row").w_full().child(
                tonal_button(
                    "detail-send-device",
                    &send_label,
                    p,
                    !s.busy && has_formats,
                    |s, _| s.send_current_to_connected(),
                )
                .grow(1.),
            ),
        );
    }
    panel = panel.child(
        row().key("detail-annotations-row").w_full().child(
            button("detail-annotations", &ann_label, p, !s.busy, move |s, _| {
                s.open_annotations(Some(book_id))
            })
            .grow(1.),
        ),
    );
    if let Some(meta_box) = details_metadata_section(s, lib, book, p) {
        panel = panel.child(meta_box);
    }
    panel = panel
        .children(details_formats_section(s, book, p, overlays))
        .children(details_files_section(s, book, p))
        .child(
            Divider::horizontal()
                .build(kit)
                .opacity(0.5)
                .key("detail-remove-divider"),
        );
    panel = if s.confirming_removal {
        panel.child(
            theme::confirmation(
                format!(
                    "Move “{}” and its formats to the library trash?",
                    book.title
                ),
                button("cancel-remove", "Cancel", p, !s.busy, |s, _| {
                    s.confirming_removal = false
                }),
                danger_button(
                    "confirm-remove",
                    "Move to trash",
                    p,
                    !s.busy,
                    true,
                    |s, _| s.remove_book(),
                ),
                p,
            )
            .key("detail-confirm-remove"),
        )
    } else {
        panel.child(
            row().key("detail-remove-btn").w_full().child(
                danger_button(
                    "remove",
                    "Remove from library…",
                    p,
                    !s.busy,
                    false,
                    |s, _| s.confirming_removal = true,
                )
                .grow(1.),
            ),
        )
    };
    wrap_sidebar(outer_panel.child(panel).scroll_bar(kit))
}

pub(crate) fn file_output_formats() -> impl Iterator<Item = &'static str> {
    bindery_formats::OUTPUT_FORMATS
        .iter()
        .copied()
        .filter(|&ext| ext != "oeb")
}

pub(super) fn ordered_output_formats(preferred: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = file_output_formats().collect();
    if let Some(pos) = out
        .iter()
        .position(|&ext| ext.eq_ignore_ascii_case(preferred))
    {
        let pref = out.remove(pos);
        out.insert(0, pref);
    }
    out
}
