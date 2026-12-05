//! Manage extra files belonging to a single selected book.
use crate::{
    State, Update, dialog,
    ui::{button, heading, muted, section},
};
use calibre_catalogue::data_files::{BookData, Entry};
use rune::{
    El, FileDialogOptions, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};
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
        action: impl FnOnce(&BookData) -> calibre_catalogue::Result<()> + Send + 'static,
    ) {
        let (Some(root), Some(id)) = (self.root(), self.selected) else {
            return;
        };
        self.run(label, move || {
            let operation = || -> calibre_catalogue::Result<Vec<Entry>> {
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
            self.message.clear();
        }
    }
}
pub fn view(s: &State, t: Theme) -> El {
    let p = s.attachments.as_ref().unwrap();
    let ready = !s.busy;
    let mut el = col()
        .w_full()
        .gap(7.)
        .child(heading("Data files", 20., t))
        .child(button("data-back", "Back to book", t, ready, |s, _| {
            s.attachments = None
        }));
    for (i, file) in p.entries.iter().enumerate() {
        let name = file.name.clone();
        el = el.child(button(
            &format!("data-row-{i}"),
            &format!("{} ({} bytes)", file.name, file.size),
            t,
            ready,
            move |s, _| {
                if let Some(p) = s.attachments.as_mut() {
                    p.selected = Some(name.clone());
                    p.name = TextEdit::new(name.as_str());
                    p.confirm = false;
                }
            },
        ));
    }
    if p.entries.is_empty() {
        el = el.child(muted("No data files attached.", t));
    }
    let edit = text_input(&p.name, type_::BODY)
        .key("data-name")
        .single_line()
        .label("File name or relative path")
        .w_full()
        .h(32.)
        .fill(t.card)
        .on_edit(|s: &mut State| &mut s.attachments.as_mut().unwrap().name);
    el = el
        .child(section("File name or relative path", t))
        .child(edit);
    let replace = p.replace;
    el = el
        .child(button(
            "data-replace",
            if replace {
                "Replace existing files: on"
            } else {
                "Replace existing files: off"
            },
            t,
            ready,
            |s, _| {
                if let Some(p) = s.attachments.as_mut() {
                    p.replace = !p.replace;
                }
            },
        ))
        .child(button("data-add", "Add a file…", t, ready, |_, tx| {
            tx.open_file(dialog("Add data file"), |s: &mut State, reply, _| {
                let Some(path) = s.picked(reply) else { return };
                let Some(p) = s.attachments.as_ref() else {
                    return;
                };
                let typed = p.name.text.trim();
                let name = if typed.is_empty() {
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    typed.to_owned()
                };
                let replace = p.replace;
                s.change_attachment("Adding data file…", move |book| {
                    book.add(&name, std::fs::File::open(path)?, replace)
                });
            });
        }));
    if let Some(selected) = &p.selected {
        let name = selected.clone();
        let save = name.clone();
        let rename = name.clone();
        el = el.child(
            row()
                .gap(5.)
                .child(button(
                    "data-save",
                    "Save a copy…",
                    t,
                    ready,
                    move |_, tx| {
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
                                if let Some(path) = s.picked(reply) {
                                    s.change_attachment("Saving data file…", move |book| {
                                        book.save(&source, &path, true)
                                    });
                                }
                            },
                        )
                    },
                ))
                .child(button(
                    "data-rename",
                    "Rename",
                    t,
                    ready && !p.name.text.trim().is_empty(),
                    move |s, _| {
                        let name = rename.clone();
                        let Some(p) = s.attachments.as_ref() else {
                            return;
                        };
                        let new = p.name.text.to_string();
                        let replace = p.replace;
                        s.change_attachment("Renaming data file…", move |book| {
                            book.rename(&name, &new, replace)
                        });
                    },
                )),
        );
        el = el.child(button(
            "data-remove",
            if p.confirm {
                "Confirm move to Trash"
            } else {
                "Move to Trash"
            },
            t,
            ready,
            move |s, _| {
                let Some(p) = s.attachments.as_mut() else {
                    return;
                };
                if p.confirm {
                    let file = name.clone();
                    s.change_attachment("Moving data file to Trash…", move |book| {
                        book.remove(&file, false)
                    });
                } else {
                    p.confirm = true
                }
            },
        ));
    }
    el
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
                    calibre_catalogue::attach_format(&root, id, &file, true)
                        .map_err(|e| e.to_string())?;
                    (root, "Format replaced")
                }
                FormatChange::Remove { root, id, fmt } => {
                    calibre_catalogue::remove_format(&root, id, &fmt).map_err(|e| e.to_string())?;
                    (root, "Format moved to library trash")
                }
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                message.into(),
            ))
        });
    }
}
