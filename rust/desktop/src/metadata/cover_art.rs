//! Cover drafts and controls for the metadata editor.
use super::{Editor, ensure_parent_dir};
use crate::{
    State, Update,
    actions::{self, Result},
    cover, dialog,
    theme::{self, Palette},
    theme::{BadgeTone, badge, button, danger_button, muted, section, text_field, tonal_button},
};
use rune::{El, Tx, col, el, row};
use rune_kit::{Collapsible, Divider, Field};
use std::path::Path;

pub(super) enum CoverEdit {
    Generate,
    RotateLeft,
    RotateRight,
    Crop,
    Trim,
}

fn crop_bounds(text: &str) -> Option<[u32; 4]> {
    let mut fields = text.split(',');
    let mut bounds = [0; 4];
    for value in &mut bounds {
        *value = fields.next()?.trim().parse().ok()?;
    }
    fields.next().is_none().then_some(bounds)
}

impl State {
    fn run_cover_edit(
        &mut self,
        label: &str,
        done: &str,
        edit: impl FnOnce(&Path) -> Result<bool> + Send + 'static,
    ) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let book_id = editor.book_id;
        let output = editor.output();
        let done = done.to_owned();
        self.run(label, move || {
            ensure_parent_dir(&output)?;
            if !edit(&output)? {
                return Ok(Update::Notice(
                    "No cover borders found.".into(),
                    theme::StatusLevel::Info,
                ));
            }
            Ok(Update::CoverDraftReady(book_id, output, done))
        });
    }

    pub(super) fn change_cover(&mut self, edit: CoverEdit) {
        let Some(editor) = &self.editor else { return };
        match edit {
            CoverEdit::Generate => {
                let title = editor.value("title").to_owned();
                let authors = bindery_formats::split_authors(editor.value("authors")).join(" & ");
                self.run_cover_edit(
                    "Generating cover…",
                    "Generated cover draft. Save changes to keep it.",
                    move |out| cover::generate(&title, &authors, out).map(|()| true),
                );
            }
            CoverEdit::Crop => {
                let Some(source) = editor.cover_path.clone() else {
                    return;
                };
                let Some([x, y, w, h]) = crop_bounds(&editor.crop_box.text) else {
                    self.set_error("Enter x, y, width, and height in pixels.");
                    return;
                };
                if x == 0 && y == 0 && editor.cover_dims == Some((w, h)) {
                    self.set_info("The crop already includes the entire cover.");
                    return;
                }
                self.run_cover_edit(
                    "Cropping cover…",
                    "Cropped cover draft. Save changes to keep it.",
                    move |out| cover::crop(&source, out, x, y, w, h).map(|()| true),
                );
            }
            CoverEdit::RotateLeft | CoverEdit::RotateRight => {
                let Some(source) = editor.cover_path.clone() else {
                    return;
                };
                let clockwise = matches!(edit, CoverEdit::RotateRight);
                self.run_cover_edit(
                    "Rotating cover…",
                    "Rotated cover draft. Save changes to keep it.",
                    move |out| cover::rotate(&source, out, clockwise).map(|()| true),
                );
            }
            CoverEdit::Trim => {
                let Some(source) = editor.cover_path.clone() else {
                    return;
                };
                self.run_cover_edit(
                    "Trimming cover borders…",
                    "Trimmed cover borders. Save changes to keep it.",
                    move |out| cover::trim(&source, out),
                );
            }
        }
    }
}

pub(super) fn default_cover_save_name(path: Option<&Path>) -> String {
    let ext = path
        .and_then(Path::extension)
        .and_then(std::ffi::OsStr::to_str)
        .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_ascii_lowercase);
    match ext {
        Some(ext) => format!("cover.{ext}"),
        None => "cover.jpg".to_owned(),
    }
}

fn save_cover(s: &mut State, tx: &mut Tx) {
    let Some(expected_book_id) = s.editor.as_ref().map(|e| e.book_id) else {
        return;
    };
    let file_name =
        default_cover_save_name(s.editor.as_ref().and_then(|e| e.cover_path.as_deref()));
    let opts = rune::FileDialogOptions {
        file_name: Some(file_name),
        ..dialog("Save cover image")
    };
    tx.save_file(opts, move |s: &mut State, answer, _| {
        if s.busy
            || s.editor
                .as_ref()
                .is_none_or(|e| e.book_id != expected_book_id)
        {
            return;
        }
        if let Some(dest) = s.picked(answer)
            && let Some(src) = s.editor.as_ref().and_then(|e| e.cover_path.clone())
        {
            let root = s.root();
            s.run("Saving cover…", move || {
                actions::save_file_copy(root.as_deref(), &src, &dest)?;
                Ok(Update::Notice(
                    format!("Saved cover to {}.", dest.display()),
                    theme::StatusLevel::Success,
                ))
            });
        }
    });
}

const COVER_IMAGE_EXTENSIONS: &[&str] =
    &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];

fn choose_cover(s: &mut State, tx: &mut Tx) {
    let Some(expected_book_id) = s.editor.as_ref().map(|e| e.book_id) else {
        return;
    };
    tx.open_file(
        dialog("Choose a book cover").filter("Cover images", COVER_IMAGE_EXTENSIONS),
        move |s: &mut State, answer, _| {
            if s.busy
                || s.editor
                    .as_ref()
                    .is_none_or(|e| e.book_id != expected_book_id)
            {
                return;
            }
            if let Some(path) = s.picked(answer) {
                let _ = s.set_cover_draft(Some(path));
            }
        },
    )
}

fn pair(left: El, right: El) -> El {
    row()
        .w_full()
        .gap(8.)
        .child(left.grow(1.))
        .child(right.grow(1.))
}

pub(super) fn card_view(editor: &Editor, p: Palette, ready: bool) -> El {
    let mut art = theme::page_card(p)
        .key("cover-drop-target")
        .w_full()
        .shrink_by(0.)
        .accepts_extensions(COVER_IMAGE_EXTENSIONS)
        .on_drop_hover(|s: &mut State, over, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.drop_hover_cover = over;
            }
        })
        .on_drop_files(|s: &mut State, files, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.drop_hover_cover = false;
            }
            if !s.busy
                && let Some(first) = files.first()
            {
                let _ = s.set_cover_draft(Some(first.clone()));
            }
        })
        .child(section("Cover art", p));
    if editor.drop_hover_cover {
        art = art.border(2., p.primary).child(
            badge("Drop image to set as cover", BadgeTone::Primary, p).key("cover-drop-badge"),
        );
    }
    art = art.child(preview(editor, p)).child(
        pair(
            tonal_button("replace-cover", "Choose image…", p, ready, choose_cover),
            button("generate-cover", "Generate", p, ready, |s, _| {
                s.change_cover(CoverEdit::Generate)
            }),
        )
        .key("cover-primary-actions"),
    );
    if editor.cover_path.is_some() {
        art = art.child(
            row().key("cover-remove-row").w_full().child(
                danger_button("remove-cover", "Remove cover", p, ready, false, |s, _| {
                    let _ = s.set_cover_draft(None);
                })
                .grow(1.),
            ),
        );
    }
    art = art.child(cover_tools(editor, p, ready));
    art = editions(art, editor, p, ready);
    if !editor.book_formats.is_empty() {
        art = art.child(format_source(editor, p, ready));
    }
    art.child(downloads(p, ready))
}

fn preview(editor: &Editor, p: Palette) -> El {
    if let Some(img) = &editor.preview {
        let mut preview_box = theme::inset_panel(p)
            .key("cover-preview-box")
            .center()
            .child(
                col()
                    .w(128.)
                    .h(192.)
                    .radius(8.)
                    .shadow(2., 10., p.shadow)
                    .child(
                        el().w(128.)
                            .h(192.)
                            .radius(8.)
                            .pixels_fit(img.pixels(), rune::SurfaceFit::Fit),
                    ),
            );
        if let Some((w, h)) = editor.cover_dims {
            preview_box = preview_box.child(muted(format!("{w} × {h} px"), p));
        }
        preview_box
    } else {
        theme::inset_panel(p)
            .key("cover-empty-box")
            .h(140.)
            .center()
            .child(muted("No cover image", p))
    }
}

fn editions(mut art: El, editor: &Editor, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    if let Some((_, editions)) = &editor.editions {
        let mut list = col()
            .key("metadata-editions")
            .w_full()
            .gap(8.)
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Matching editions", p));
        for (index, edition) in editions.iter().enumerate() {
            let title = edition
                .values
                .get("title")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled edition");
            let details: Vec<&str> = ["authors", "publisher", "pubdate"]
                .into_iter()
                .filter_map(|k| edition.values.get(k).map(String::as_str))
                .chain(edition.identifiers.get("isbn").map(String::as_str))
                .filter(|s| !s.is_empty())
                .collect();
            let row_el = rune_kit::ListRow::new(title)
                .key(format!("metadata-edition-{index}"))
                .description(details.join(", "))
                .disabled(!ready)
                .on_press(move |s: &mut State| {
                    if !s.busy {
                        s.select_edition(index);
                    }
                })
                .build(kit);
            list = list.child(row_el);
        }
        art = art.child(list);
    }
    if editor.kindle_editions.len() > 1 {
        let mut list = col()
            .key("metadata-kindle-editions")
            .w_full()
            .gap(8.)
            .child(Divider::horizontal().build(kit).opacity(0.5))
            .child(section("Kindle editions", p));
        for (i, edition) in editor.kindle_editions.iter().enumerate() {
            let selected = edition.path.clone();
            let active = editor.cover_path.as_ref() == Some(&edition.path);
            let title = format!("Kindle cover {}", i + 1);
            let (w, h) = edition.dimensions;
            let detail = format!("{w} × {h} px ({})", edition.asin);
            let row_el = rune_kit::ListRow::new(&title)
                .key(format!("kindle-edition-{i}"))
                .description(detail)
                .selected(active)
                .disabled(!ready)
                .on_press(move |s: &mut State| {
                    if !s.busy {
                        let _ = s.set_cover_draft(Some(selected.clone()));
                    }
                })
                .build(kit)
                .label(format!("{title}, {w} by {h} pixels"))
                .help(format!("ASIN: {}", edition.asin));
            list = list.child(row_el);
        }
        art = art.child(list);
    }
    art
}

fn cover_tools(editor: &Editor, p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    let has_cover = editor.cover_path.is_some();
    let book_id = editor.book_id;
    let mut drawer = theme::inset_panel(p)
        .key("metadata-cover-tools")
        .gap(8.)
        .child(pair(
            rune_kit::CopyButton::on_press_tx(|s: &mut State, _| s.copy_cover_to_clipboard())
                .bind(&editor.copy_cover_state, |s: &mut State| {
                    s.editor
                        .as_mut()
                        .map_or(&mut s.scratch_copy, |e| &mut e.copy_cover_state)
                })
                .show_label(true)
                .label("Copy")
                .copied_label("Copied")
                .variant(rune_kit::ButtonVariant::Outline)
                .control_size(rune_kit::ControlSize::Large)
                .disabled(!(ready && has_cover))
                .build(kit)
                .max_w_full()
                .key("copy-cover"),
            button("paste-cover", "Paste", p, ready, move |_, tx| {
                State::paste_cover_from_clipboard(book_id, tx)
            }),
        ));
    if has_cover {
        drawer = drawer
            .child(pair(
                button("rotate-left", "Rotate left", p, ready, |s, _| {
                    s.change_cover(CoverEdit::RotateLeft)
                }),
                button("rotate", "Rotate right", p, ready, |s, _| {
                    s.change_cover(CoverEdit::RotateRight)
                }),
            ))
            .child(pair(
                button("trim-cover", "Trim borders", p, ready, |s, _| {
                    s.change_cover(CoverEdit::Trim)
                }),
                button("save-cover-file", "Save cover…", p, ready, save_cover),
            ))
            .child(
                Field::new()
                    .label("Crop (x, y, width, height in px)")
                    .control(
                        row()
                            .w_full()
                            .gap(8.)
                            .center_y()
                            .child(
                                text_field(
                                    &editor.crop_box,
                                    "crop-box",
                                    "Crop rectangle",
                                    "0, 0, width, height",
                                    p,
                                    ready,
                                    |s: &mut State| {
                                        if let Some(ed) = s.editor.as_mut() {
                                            &mut ed.crop_box
                                        } else {
                                            &mut s.scratch_edit
                                        }
                                    },
                                )
                                .grow(1.)
                                .min_w(0.),
                            )
                            .child(button("crop", "Crop", p, ready, |s, _| {
                                s.change_cover(CoverEdit::Crop)
                            })),
                    )
                    .build(kit),
            );
    }
    Collapsible::new("Edit cover", editor.cover_tools_open)
        .arrow_always()
        .disabled(!ready)
        .on_toggle(|s: &mut State| {
            if let Some(ed) = s.editor.as_mut() {
                ed.cover_tools_open = !ed.cover_tools_open;
            }
        })
        .child(drawer)
        .build(kit)
        .key("toggle-cover-tools")
}

fn format_source(editor: &Editor, p: Palette, ready: bool) -> El {
    let fmt_labels: Vec<&str> = editor
        .book_formats
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    let fmt_picker = row().w_full().child(theme::segmented_control_scroll(
        "meta-formats",
        "Source format",
        &fmt_labels,
        editor
            .selected_format
            .min(fmt_labels.len().saturating_sub(1)),
        p,
        ready,
        |s, idx, _| {
            if let Some(ed) = s.editor.as_mut() {
                ed.selected_format = idx;
            }
        },
    ));
    col()
        .key("metadata-from-format")
        .w_full()
        .gap(8.)
        .child(Divider::horizontal().build(theme::kit_ref(p)).opacity(0.5))
        .child(section("From book format", p))
        .child(fmt_picker)
        .child(pair(
            button("extract-meta-format", "Read metadata", p, ready, |s, _| {
                s.extract_from_format(false)
            }),
            button("extract-cover-format", "Extract cover", p, ready, |s, _| {
                s.extract_from_format(true)
            }),
        ))
}

fn downloads(p: Palette, ready: bool) -> El {
    let kit = theme::kit_ref(p);
    col()
        .key("metadata-download-section")
        .w_full()
        .gap(8.)
        .child(Divider::horizontal().build(kit).opacity(0.5))
        .child(section("Download metadata", p))
        .child(muted(
            "Look up bibliographic fields and covers from configured sources before saving.",
            p,
        ))
        .child(
            row().w_full().child(
                tonal_button(
                    "lookup-all",
                    "Download metadata & cover",
                    p,
                    ready,
                    |s, _| s.download_metadata(None),
                )
                .grow(1.),
            ),
        )
        .child(pair(
            button("lookup-amazon", "Amazon", p, ready, |s, _| {
                s.download_metadata(Some("Amazon.com"))
            }),
            button("lookup-google", "Google Books", p, ready, |s, _| {
                s.download_metadata(Some("Google"))
            }),
        ))
        .child(
            row().w_full().child(
                button(
                    "lookup-kindle-hires",
                    "Download Kindle covers",
                    p,
                    ready,
                    |s, _| s.download_metadata(Some(bindery_providers::KINDLE_COVERS)),
                )
                .grow(1.),
            ),
        )
}
