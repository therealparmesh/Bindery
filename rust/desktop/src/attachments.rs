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

pub struct Pane {
    pub entries: Vec<Entry>,
    name: TextEdit,
    selected: Option<String>,
    replace: bool,
    confirm: bool,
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
    pub fn open_attachments(&mut self) {
        self.attachments = Some(Pane::default());
        self.change_attachment("Loading data files…", |_| Ok(()));
    }
    fn change_attachment(
        &mut self,
        label: &str,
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
            ))
        });
    }
    pub fn attachment_result(&mut self, root: &Path, id: i64, entries: Vec<Entry>) {
        if self.selected == Some(id)
            && self.root().as_deref() == Some(root)
            && let Some(p) = self.attachments.as_mut()
        {
            p.entries = entries;
            p.confirm = false;
            p.selected = None;
            p.name = TextEdit::new("");
            self.clear_message();
        }
    }
}
pub fn view(s: &State, pane: &Pane, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let ready = !s.busy;
    let outer = rune::col()
        .key("attachments-scroll")
        .w_full()
        .grow(1.)
        .min_w(0.)
        .min_h(0.)
        .padding(16.)
        .gap(10.)
        .radius(14.)
        .fill(p.surface_container_low)
        .border(1., p.outline_variant)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let mut el = rune::col()
        .w_full()
        .gap(10.)
        .shrink_by(0.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(heading("Data files", 18., p).grow(1.))
                .child(button("data-back", "Back", p, ready, |s, _| {
                    s.attachments = None
                })),
        )
        .child(muted(
            "Companion files stored inside this book’s data/ folder.",
            p,
        ))
        .child(Divider::horizontal().build(kit));

    if pane.entries.is_empty() {
        el = el.child(
            rune::col()
                .key("data-empty")
                .w_full()
                .py(18.)
                .px(12.)
                .gap(4.)
                .radius(10.)
                .fill(p.surface_container)
                .border(1., p.outline_variant)
                .center()
                .child(title_sm("No data files attached", p))
                .child(
                    muted(
                        "Add companion files such as notes, maps, or fonts to keep them alongside this book.",
                        p,
                    )
                    .align(rune::Align::Center),
                ),
        );
    } else {
        el = el.child(section("Attached files", p));
        for (i, file) in pane.entries.iter().enumerate() {
            let name = file.name.clone();
            let active = pane.selected.as_deref() == Some(file.name.as_str());
            el = el.child(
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
                    .key(format!("data-row-{i}")),
            );
        }
    }

    el = el
        .child(Divider::horizontal().build(kit))
        .child(
            Field::new()
                .label("File name or relative path")
                .control(text_field(
                    &pane.name,
                    "data-name",
                    "File name or relative path",
                    "Optional name when adding or renaming…",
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
                .build(kit),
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
            |_, tx| {
                tx.open_file(dialog("Add data file"), |s: &mut State, reply, _| {
                    let Some(path) = s.picked(reply) else { return };
                    let Some(a) = s.attachments.as_ref() else {
                        return;
                    };
                    let typed = a.name.text.trim();
                    let name = if typed.is_empty() {
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    } else {
                        typed.to_owned()
                    };
                    let replace = a.replace;
                    s.change_attachment("Adding data file…", move |book| {
                        book.add(&name, std::fs::File::open(path)?, replace)
                    });
                });
            },
        ));

    if let Some(selected) = &pane.selected {
        let name = selected.clone();
        let save = name.clone();
        let rename = name.clone();
        el = el.child(
            row()
                .gap(6.)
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
                                ..dialog("Save data file")
                            },
                            move |s: &mut State, reply, _| {
                                if s.root().as_deref() != Some(root.as_path())
                                    || s.selected != Some(id)
                                    || s.attachments.is_none()
                                {
                                    return;
                                }
                                if let Some(path) = s.picked(reply) {
                                    s.change_attachment("Saving data file…", move |book| {
                                        book.save(&source, &path, true)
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
                        ready && !pane.name.text.trim().is_empty(),
                        move |s, _| {
                            let name = rename.clone();
                            let Some(a) = s.attachments.as_ref() else {
                                return;
                            };
                            let new = a.name.text.to_string();
                            let replace = a.replace;
                            s.change_attachment("Renaming data file…", move |book| {
                                book.rename(&name, &new, replace)
                            });
                        },
                    )
                    .grow(1.),
                ),
        );
        el = el.child(danger_button(
            "data-remove",
            if pane.confirm {
                "Confirm move to library trash"
            } else {
                "Move to library trash"
            },
            p,
            ready,
            pane.confirm,
            move |s, _| {
                let Some(a) = s.attachments.as_mut() else {
                    return;
                };
                if a.confirm {
                    let file = name.clone();
                    s.change_attachment("Moving data file to library trash…", move |book| {
                        book.remove(&file, false)
                    });
                } else {
                    a.confirm = true
                }
            },
        ));
    }
    outer.child(el).scroll_bar(kit)
}

pub enum FormatChange {
    Replace {
        root: PathBuf,
        id: i64,
        fmt: String,
        file: PathBuf,
    },
    Remove {
        root: PathBuf,
        id: i64,
        fmt: String,
    },
}
impl FormatChange {
    pub fn question(&self) -> String {
        match self {
            Self::Replace { fmt, .. } => format!("Replace the existing {fmt} format?"),
            Self::Remove { fmt, .. } => format!("Move the {fmt} format to the library trash?"),
        }
    }
}
impl State {
    pub fn finish_format_change(&mut self) {
        let Some(change) = self.format_change.take() else {
            return;
        };
        self.run("Updating book formats…", move || {
            let (root, message) = match change {
                FormatChange::Replace { root, id, file, .. } => {
                    bindery_catalogue::attach_format(&root, id, &file, true)
                        .map_err(|e| e.to_string())?;
                    (root, "Format replaced.")
                }
                FormatChange::Remove { root, id, fmt } => {
                    bindery_catalogue::remove_format(&root, id, &fmt).map_err(|e| e.to_string())?;
                    (root, "Format moved to library trash.")
                }
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                message.into(),
                crate::theme::StatusLevel::Success,
            ))
        });
    }
}
