use crate::{
    State,
    theme::Palette,
    ui::{button, chip_button, field_label, filled_button, heading, text_field},
};
use bindery_catalogue::kepub_preferences::Defaults;
use rune::{El, TextEdit, col, row};

pub struct Editor {
    prefs: Defaults,
    fields: [TextEdit; 6],
}
impl Editor {
    fn load() -> bindery_catalogue::Result<Self> {
        let prefs = Defaults::load()?;
        let fields = [
            prefs.kepub_hyphenation_min_chars.to_string(),
            prefs.kepub_hyphenation_min_chars_before.to_string(),
            prefs.kepub_hyphenation_min_chars_after.to_string(),
            prefs.kepub_hyphenation_limit_lines.to_string(),
            prefs.kepub_max_image_size.clone(),
            prefs.flow_size.to_string(),
        ]
        .map(|s| TextEdit::new(s.as_str()));
        Ok(Self { prefs, fields })
    }
    fn save(&self) -> bindery_catalogue::Result<()> {
        let mut cfg = self.prefs.clone();
        let number = |i: usize| {
            self.fields[i]
                .text
                .trim()
                .parse::<i32>()
                .map_err(|_| "Hyphenation values must be whole numbers.")
        };
        cfg.kepub_hyphenation_min_chars = number(0)?;
        cfg.kepub_hyphenation_min_chars_before = number(1)?;
        cfg.kepub_hyphenation_min_chars_after = number(2)?;
        cfg.kepub_hyphenation_limit_lines = number(3)?;
        cfg.kepub_max_image_size = self.fields[4].text.trim().to_owned();
        cfg.flow_size = self.fields[5]
            .text
            .trim()
            .parse()
            .map_err(|_| "Maximum chapter size must be a non-negative whole number.")?;
        cfg.save()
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
    let labels = [
        "Minimum word length",
        "Characters before hyphen",
        "Characters after hyphen",
        "Consecutive hyphenated lines",
        "Maximum image size (none, profile, or WIDTHxHEIGHT)",
        "Maximum chapter size (KiB, 0 for unlimited)",
    ];
    if prefs.kepub_affect_hyphenation {
        let mut hyphen = col()
            .key("kepub-hyphen-options")
            .w_full()
            .gap(6.)
            .child(toggle(
                "kepub-hyphen-off",
                "Disable hyphenation",
                prefs.kepub_disable_hyphenation,
                true,
                |v| &mut v.kepub_disable_hyphenation,
            ));
        if !prefs.kepub_disable_hyphenation {
            let mut limits = col().key("kepub-hyphen-limits").w_full().gap(6.);
            for (i, label) in labels.iter().take(4).enumerate() {
                limits = limits.child(field_label(label, p)).child(text_field(
                    &edit.fields[i],
                    format!("kepub-option-{i}"),
                    *label,
                    "",
                    p,
                    ready,
                    move |s: &mut State| &mut s.kepub_editor.as_mut().unwrap().fields[i],
                ));
            }
            hyphen = hyphen.child(limits);
        }
        pane = pane.child(hyphen);
    }
    let mut fixed = col().key("kepub-fixed-fields").w_full().gap(6.);
    for (offset, label) in labels.iter().skip(4).enumerate() {
        let i = offset + 4;
        fixed = fixed.child(field_label(label, p)).child(text_field(
            &edit.fields[i],
            format!("kepub-option-{i}"),
            *label,
            "",
            p,
            ready,
            move |s: &mut State| &mut s.kepub_editor.as_mut().unwrap().fields[i],
        ));
    }
    pane.child(fixed).child(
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
