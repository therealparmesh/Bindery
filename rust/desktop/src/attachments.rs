//! Manage extra files belonging to a single selected book.
use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        button, danger_button, filled_button, heading, muted, section, text_field, title_sm,
        tonal_button,
    },
};
use bindery_catalogue::data_files::{BookData, Entry};
use rune::{El, FileDialogOptions, ScrollSpec, TextEdit, row};
use rune_kit::{Divider, Field, ScrollBar};
use std::path::{Path, PathBuf};

pub(crate) struct Pane {
    pub(crate) entries: Vec<Entry>,
    pub(crate) name: TextEdit,
    selected: Option<String>,
    replace: bool,
    pub(crate) confirm: bool,
}
impl Default for Pane {
    fn default() -> Self {
        Self {
            entries: vec![],
            name: TextEdit::new(""),
            selected: None,
            replace: false,
            confirm: false,
        }
    }
}
impl State {
    pub(crate) fn open_attachments(&mut self) {
        self.attachments = Some(Pane::default());
        self.convert_target_combo.close();
        self.focused_inputs.clear();
        self.change_attachment("Loading attached files…", None, |_| Ok(()));
    }
    fn change_attachment(
        &mut self,
        label: &str,
        done_message: Option<String>,
        action: impl FnOnce(&BookData) -> bindery_catalogue::Result<()> + Send + 'static,
    ) {
        let (Some(root), Some(id)) = (self.root(), self.selected) else {
            return;
        };
        self.run(label, move || {
            let operation = || -> bindery_catalogue::Result<Vec<Entry>> {
                let store = BookData::open(&root, id)?;
                action(&store)?;
                store.list()
            };
            Ok(Update::Attachments(
                root.clone(),
                id,
                operation().map_err(|e| e.to_string())?,
                done_message,
            ))
        });
    }
    pub(crate) fn attachment_result(
        &mut self,
        root: &Path,
        id: i64,
        entries: Vec<Entry>,
        notice: Option<String>,
    ) {
        if self.selected == Some(id)
            && self.root().as_deref() == Some(root)
            && let Some(p) = self.attachments.as_mut()
        {
            p.entries = entries;
            p.confirm = false;
            p.selected = None;
            p.name = TextEdit::new("");
            if let Some(msg) = notice {
                self.set_success(msg);
            } else {
                self.clear_message();
            }
        }
    }
}
pub(crate) fn view(s: &State, pane: &Pane, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let ready = !s.busy;
    let outer = rune::col()
        .key("attachments-scroll")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(16.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let mut el = rune::col()
        .w_full()
        .gap(12.)
        .shrink_by(0.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(heading("Attached files", 18., p).grow(1.))
                .child(button("data-back", "Back", p, ready, |s, _| {
                    s.attachments = None
                })),
        )
        .child(muted(
            "Keep companion files like notes, maps, or fonts alongside this book.",
            p,
        ))
        .child(Divider::horizontal().build(kit));

    if pane.entries.is_empty() {
        el = el.child(
            crate::theme::inset_panel(p)
                .key("data-empty")
                .py(20.)
                .px(12.)
                .gap(8.)
                .center()
                .child(title_sm("No attached files yet", p))
                .child(
                    muted("Add a file to keep it alongside this book.", p)
                        .align(rune::Align::Center),
                ),
        );
    } else {
        let mut list = rune::col().w_full().gap(4.);
        for (i, file) in pane.entries.iter().enumerate() {
            let name = file.name.clone();
            let active = pane.selected.as_deref() == Some(file.name.as_str());
            list = list.child(
                rune_kit::SidebarRow::new(&file.name)
                    .detail(crate::ui::format_file_size(file.size))
                    .selected(active)
                    .on_select(move |s: &mut State, _| {
                        if !s.busy
                            && let Some(a) = s.attachments.as_mut()
                        {
                            a.selected = Some(name.clone());
                            a.name = TextEdit::new(name.as_str());
                            a.confirm = false;
                        }
                    })
                    .build(crate::theme::kit_ref(p))
                    .key(format!(
                        "data-row-{i}-{}",
                        crate::theme::key_slug(&file.name)
                    )),
            );
        }
        el = el
            .child(section("Files", p).key("data-files-section"))
            .child(list.key("data-list"));
    }

    el = el
        .child(
            Divider::horizontal()
                .build(kit)
                .key("data-controls-divider"),
        )
        .child(crate::theme::switch_control(
            "data-replace",
            "Replace existing files",
            pane.replace,
            p,
            ready,
            |s| {
                if let Some(a) = s.attachments.as_mut() {
                    a.replace = !a.replace;
                }
            },
        ))
        .child(filled_button(
            "data-add",
            "Add a file…",
            p,
            ready,
            |s, tx| {
                let (Some(root), Some(id)) = (s.root(), s.selected) else {
                    return;
                };
                tx.open_file(
                    dialog("Add attached file"),
                    move |s: &mut State, reply, _| {
                        if s.busy
                            || s.root().as_deref() != Some(root.as_path())
                            || s.selected != Some(id)
                            || s.attachments.is_none()
                        {
                            return;
                        }
                        let Some(path) = s.picked(reply) else { return };
                        let Some(a) = s.attachments.as_ref() else {
                            return;
                        };
                        let name = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        let replace = a.replace;
                        let notice = format!("Added “{name}”.");
                        s.change_attachment("Adding attached file…", Some(notice), move |book| {
                            book.add(&name, std::fs::File::open(path)?, replace)
                        });
                    },
                );
            },
        ));

    if let Some(selected) = &pane.selected {
        let name = selected.clone();
        let save = name.clone();
        let rename = name.clone();
        el = el
            .child(
                Divider::horizontal()
                    .build(kit)
                    .key("data-selected-divider"),
            )
            .child(
                Field::new()
                    .label("File name")
                    .control(text_field(
                        &pane.name,
                        "data-name",
                        "File name",
                        "Enter a new file name…",
                        p,
                        ready,
                        |s: &mut State| {
                            if let Some(p) = s.attachments.as_mut() {
                                &mut p.name
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    ))
                    .build(kit)
                    .key("data-name-field"),
            )
            .child(
                row()
                    .key("data-selected-actions")
                    .gap(8.)
                    .child(
                        tonal_button("data-save", "Save copy…", p, ready, move |s, tx| {
                            let (Some(root), Some(id)) = (s.root(), s.selected) else {
                                return;
                            };
                            let source = save.clone();
                            let base = Path::new(&source)
                                .file_name()
                                .map(|v| v.to_string_lossy().into_owned());
                            tx.save_file(
                                FileDialogOptions {
                                    file_name: base,
                                    ..dialog("Save attached file")
                                },
                                move |s: &mut State, reply, _| {
                                    if s.busy
                                        || s.root().as_deref() != Some(root.as_path())
                                        || s.selected != Some(id)
                                        || s.attachments.is_none()
                                    {
                                        return;
                                    }
                                    if let Some(path) = s.picked(reply) {
                                        let root = root.clone();
                                        let source = source.clone();
                                        let notice = format!("Saved copy to {}.", path.display());
                                        s.run("Saving attached file…", move || {
                                            let dest = crate::actions::export_destination(
                                                Some(&root),
                                                &path,
                                            )?;
                                            let store = BookData::open(&root, id)
                                                .map_err(|e| e.to_string())?;
                                            store
                                                .save(&source, &dest, true)
                                                .map_err(|e| e.to_string())?;
                                            Ok(Update::Notice(
                                                notice,
                                                crate::theme::StatusLevel::Success,
                                            ))
                                        });
                                    }
                                },
                            )
                        })
                        .grow(1.),
                    )
                    .child(
                        button(
                            "data-rename",
                            "Rename",
                            p,
                            ready
                                && !pane.name.text.trim().is_empty()
                                && pane.name.text.trim() != selected.as_str(),
                            move |s, _| {
                                let name = rename.clone();
                                let Some(a) = s.attachments.as_ref() else {
                                    return;
                                };
                                let new = a.name.text.trim().to_owned();
                                if new.is_empty() || new == name {
                                    return;
                                }
                                let replace = a.replace;
                                let notice = format!("Renamed to “{new}”.");
                                s.change_attachment(
                                    "Renaming attached file…",
                                    Some(notice),
                                    move |book| book.rename(&name, &new, replace),
                                );
                            },
                        )
                        .grow(1.),
                    ),
            );
        if pane.confirm {
            el = el.child(
                crate::theme::confirmation(
                    format!("Move “{name}” to Trash?"),
                    button("data-remove-cancel", "Cancel", p, ready, |s, _| {
                        if let Some(a) = s.attachments.as_mut() {
                            a.confirm = false;
                        }
                    }),
                    danger_button(
                        "data-remove",
                        "Move to Trash",
                        p,
                        ready,
                        true,
                        move |s, _| {
                            let file = name.clone();
                            let notice = format!("Moved “{file}” to Trash.");
                            s.change_attachment(
                                "Moving file to Trash…",
                                Some(notice),
                                move |book| book.remove(&file, false),
                            );
                        },
                    ),
                    p,
                )
                .key("data-confirm-row"),
            );
        } else {
            el = el.child(danger_button(
                "data-remove",
                "Move to Trash…",
                p,
                ready,
                false,
                |s, _| {
                    if let Some(a) = s.attachments.as_mut() {
                        a.confirm = true;
                    }
                },
            ));
        }
    }
    outer.child(el).scroll_bar(kit)
}

pub(crate) enum FormatChange {
    Replace {
        root: PathBuf,
        id: i64,
        fmt: String,
        file: PathBuf,
    },
    ConvertReplace {
        root: PathBuf,
        id: i64,
        ext: &'static str,
        source: PathBuf,
    },
    Remove {
        root: PathBuf,
        id: i64,
        fmt: String,
    },
}
impl FormatChange {
    pub(crate) fn question(&self) -> String {
        match self {
            Self::Replace { fmt, .. } => {
                format!(
                    "Replace the existing {fmt} format? The previous copy will move to library trash."
                )
            }
            Self::ConvertReplace { ext, .. } => format!(
                "Convert and replace the existing {} format? The previous copy will move to library trash.",
                ext.to_uppercase()
            ),
            Self::Remove { fmt, .. } => format!("Move the {fmt} format to the library trash?"),
        }
    }
}
impl State {
    pub(crate) fn finish_format_change(&mut self) {
        if self.busy {
            return;
        }
        let Some(change) = self.format_change.take() else {
            return;
        };
        let label = match &change {
            FormatChange::ConvertReplace { .. } => "Converting for the library…",
            _ => "Updating book formats…",
        };
        self.run(label, move || {
            let (root, message) = match change {
                FormatChange::Replace { root, id, file, .. } => {
                    bindery_catalogue::attach_format_archived(&root, id, &file, true)
                        .map_err(|e| e.to_string())?;
                    (root, "Format replaced.".to_owned())
                }
                FormatChange::ConvertReplace {
                    root,
                    id,
                    ext,
                    source,
                } => {
                    let msg = crate::convert_and_attach_format(&root, id, &source, ext, true)?;
                    (root, msg)
                }
                FormatChange::Remove { root, id, fmt } => {
                    bindery_catalogue::remove_format(&root, id, &fmt).map_err(|e| e.to_string())?;
                    (root, "Format moved to library trash.".to_owned())
                }
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                message,
                crate::theme::StatusLevel::Success,
            ))
        });
    }
}
