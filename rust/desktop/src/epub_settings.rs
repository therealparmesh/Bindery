use crate::{
    State,
    theme::Palette,
    ui::{button, chip_button, filled_button, heading},
};
use bindery_catalogue::epub_preferences::Defaults;
use rune::{El, col, row};

pub struct Editor {
    prefs: Defaults,
}
impl Editor {
    fn load() -> bindery_catalogue::Result<Self> {
        Ok(Self {
            prefs: Defaults::load()?,
        })
    }
    fn save(&self) -> bindery_catalogue::Result<()> {
        self.prefs.save()
    }
}
pub fn view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let Some(edit) = &s.epub_editor else {
        return button(
            "epub-options",
            "EPUB output settings",
            p,
            ready,
            |s, _| match Editor::load() {
                Ok(edit) => s.epub_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let mut pane = col()
        .key("epub-editor")
        .w_full()
        .gap(6.)
        .child(heading("EPUB output settings", 16., p))
        .child(chip_button(
            "epub-version",
            &format!("EPUB version: {}", edit.prefs.epub_version),
            edit.prefs.epub_version == "3",
            p,
            ready,
            |s, _| {
                if let Some(edit) = s.epub_editor.as_mut() {
                    let version = &mut edit.prefs.epub_version;
                    *version = if version == "2" { "3" } else { "2" }.into();
                }
            },
        ));
    type Setting = fn(&mut Defaults) -> &mut bool;
    for (key, label, enabled, field) in [
        (
            "epub-inline-toc",
            "Include table of contents page",
            edit.prefs.epub_inline_toc,
            (|p: &mut Defaults| &mut p.epub_inline_toc) as Setting,
        ),
        (
            "epub-preserve-breaks",
            "Keep chapters together at page breaks",
            edit.prefs.dont_split_on_page_breaks,
            |p| &mut p.dont_split_on_page_breaks,
        ),
    ] {
        pane = pane.child(chip_button(
            key,
            &format!("{label}: {}", if enabled { "On" } else { "Off" }),
            enabled,
            p,
            ready,
            move |s, _| {
                if let Some(edit) = s.epub_editor.as_mut() {
                    let v = field(&mut edit.prefs);
                    *v = !*v;
                }
            },
        ));
    }
    if edit.prefs.epub_inline_toc {
        let at_end = edit.prefs.epub_toc_at_end;
        pane = pane.child(chip_button(
            "epub-toc-end",
            &format!(
                "Place table of contents at end: {}",
                if at_end { "On" } else { "Off" }
            ),
            at_end,
            p,
            ready,
            |s, _| {
                if let Some(edit) = s.epub_editor.as_mut() {
                    edit.prefs.epub_toc_at_end = !edit.prefs.epub_toc_at_end;
                }
            },
        ));
    }
    pane.child(
        row()
            .gap(6.)
            .pt(4.)
            .child(filled_button(
                "epub-save",
                "Save settings",
                p,
                ready,
                |s, _| {
                    if let Some(edit) = s.epub_editor.as_ref() {
                        match edit.save() {
                            Ok(()) => {
                                s.epub_editor = None;
                                s.message = "Saved EPUB output settings.".into();
                            }
                            Err(e) => s.message = e.to_string(),
                        }
                    }
                },
            ))
            .child(button("epub-cancel", "Cancel", p, ready, |s, _| {
                s.epub_editor = None
            })),
    )
}
