use crate::{
    State,
    theme::Palette,
    ui::{button, chip_button, filled_button, heading},
};
use bindery_catalogue::kepub_preferences::Defaults;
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
    let Some(edit) = &s.kepub_editor else {
        return button(
            "kepub-options",
            "Kobo KEPUB output settings",
            p,
            !s.busy,
            |s, _| match Editor::load() {
                Ok(edit) => s.kepub_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let ready = !s.busy;
    let mut pane = col().key("kepub-editor").w_full().gap(6.).child(heading(
        "Kobo KEPUB output settings",
        16.,
        p,
    ));
    let toggle = |id: &str,
                  label: &str,
                  value: bool,
                  active: bool,
                  field: fn(&mut Defaults) -> &mut bool| {
        chip_button(
            id,
            &format!("{label}: {}", if value { "On" } else { "Off" }),
            value,
            p,
            ready && active,
            move |s, _| {
                if let Some(editor) = &mut s.kepub_editor {
                    let v = field(&mut editor.prefs);
                    *v = !*v;
                }
            },
        )
    };
    let prefs = &edit.prefs;
    pane = pane
        .child(toggle(
            "kepub-justify",
            "Prefer justified text",
            prefs.kepub_prefer_justification,
            true,
            |v| &mut v.kepub_prefer_justification,
        ))
        .child(toggle(
            "kepub-hyphen",
            "Customize hyphenation",
            prefs.kepub_affect_hyphenation,
            true,
            |v| &mut v.kepub_affect_hyphenation,
        ))
        .child(toggle(
            "kepub-preserve-breaks",
            "Keep page breaks inside chapters",
            prefs.dont_split_on_page_breaks,
            true,
            |v| &mut v.dont_split_on_page_breaks,
        ));
    if prefs.kepub_affect_hyphenation {
        pane = pane.child(toggle(
            "kepub-hyphen-off",
            "Disable hyphenation",
            prefs.kepub_disable_hyphenation,
            true,
            |v| &mut v.kepub_disable_hyphenation,
        ));
    }
    pane.child(
        row()
            .key("kepub-actions")
            .gap(6.)
            .pt(4.)
            .child(filled_button(
                "kepub-options-save",
                "Save settings",
                p,
                ready,
                |s, _| {
                    if let Some(edit) = &s.kepub_editor {
                        match edit.save() {
                            Ok(()) => {
                                s.kepub_editor = None;
                                s.message = "Saved Kobo KEPUB settings.".into();
                            }
                            Err(e) => s.message = e.to_string(),
                        }
                    }
                },
            ))
            .child(button(
                "kepub-options-cancel",
                "Cancel",
                p,
                ready,
                |s, _| s.kepub_editor = None,
            )),
    )
}
