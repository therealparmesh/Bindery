//! Desktop panel for Bindery's active conversion preferences (`look_and_feel`
//! options applied by `ebook-rs`: smart punctuation, paragraph spacing, extra CSS).

use crate::{
    State, Update,
    theme::Palette,
    ui::{button, field_label, filled_button, heading, text_field},
};
use bindery_catalogue::conversion_preferences::Defaults;
use rune::{El, TextEdit, col, row};

pub struct Editor {
    prefs: Defaults,
    extra_css: TextEdit,
}

impl Editor {
    pub(crate) fn load() -> bindery_catalogue::Result<Self> {
        let prefs = Defaults::load()?;
        let extra_css = TextEdit::new(prefs.look_and_feel.extra_css.clone().unwrap_or_default());
        Ok(Self { prefs, extra_css })
    }

    fn prepared(&self) -> Defaults {
        let mut prefs = self.prefs.clone();
        prefs.look_and_feel.extra_css = non_empty(&self.extra_css.text);
        prefs
    }

    #[cfg(test)]
    pub(crate) fn prefs(&self) -> &Defaults {
        &self.prefs
    }
}

fn non_empty(raw: &str) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

pub fn view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let Some(edit) = &s.conversion_editor else {
        return button(
            "conversion-options",
            "Conversion settings",
            p,
            ready,
            |s, _| match Editor::load() {
                Ok(edit) => s.conversion_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let lf = &edit.prefs.look_and_feel;
    let mut pane = col()
        .key("conversion-editor")
        .w_full()
        .gap(6.)
        .child(heading("Conversion settings", 16., p))
        .child(
            row()
                .gap(6.)
                .child(filled_button(
                    "conv-save",
                    "Save settings",
                    p,
                    ready,
                    |s, _| {
                        let Some(prefs) = s.conversion_editor.as_ref().map(Editor::prepared) else {
                            return;
                        };
                        s.run("Saving conversion settings…", move || {
                            prefs.save().map_err(|e| e.to_string())?;
                            Ok(Update::ConversionSettingsSaved)
                        });
                    },
                ))
                .child(button("conv-cancel", "Close", p, ready, |s, _| {
                    s.conversion_editor = None;
                })),
        );

    type Toggle = fn(&mut Defaults) -> &mut bool;
    for (key, label, enabled, field) in [
        (
            "conv-remove-spacing",
            "Remove spacing between paragraphs",
            lf.remove_paragraph_spacing,
            (|p: &mut Defaults| &mut p.look_and_feel.remove_paragraph_spacing) as Toggle,
        ),
        (
            "conv-smarten",
            "Smarten punctuation",
            lf.smarten_punctuation,
            |p| &mut p.look_and_feel.smarten_punctuation,
        ),
    ] {
        pane = pane.child(crate::theme::switch_control(
            key,
            label,
            enabled,
            p,
            ready,
            move |s| {
                if let Some(edit) = s.conversion_editor.as_mut() {
                    let v = field(&mut edit.prefs);
                    *v = !*v;
                }
            },
        ));
    }

    pane.child(field_label("Extra CSS", p)).child(text_field(
        &edit.extra_css,
        "conv-extra-css",
        "Extra CSS",
        "",
        p,
        ready,
        |s: &mut State| {
            if let Some(ed) = s.conversion_editor.as_mut() {
                &mut ed.extra_css
            } else {
                &mut s.scratch_edit
            }
        },
    ))
}
