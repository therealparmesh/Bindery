use crate::{
    State,
    ui::{button, heading, muted},
};
use calibre_catalogue::kepub_preferences::Defaults;
use rune::{El, TextEdit, col, row, text_input, tok::Theme};

pub struct Editor {
    prefs: Defaults,
    fields: [TextEdit; 6],
}
impl Editor {
    fn load() -> calibre_catalogue::Result<Self> {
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
    fn save(&self) -> calibre_catalogue::Result<()> {
        let mut cfg = self.prefs.clone();
        let number = |i: usize| {
            self.fields[i]
                .text
                .trim()
                .parse::<i32>()
                .map_err(|_| "Hyphenation values must be whole numbers")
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
            .map_err(|_| "Flow size must be a non-negative whole number")?;
        cfg.save()
    }
}

pub fn view(s: &State, t: Theme) -> El {
    let Some(edit) = &s.kepub_editor else {
        return button(
            "kepub-options",
            "Kobo conversion settings",
            t,
            !s.busy,
            |s, _| match Editor::load() {
                Ok(edit) => s.kepub_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let ready = !s.busy;
    let mut pane = col()
        .w_full()
        .gap(5.)
        .child(heading("Kobo conversion settings", 17., t));
    let toggle = |id: &str,
                  label: &str,
                  value: bool,
                  active: bool,
                  field: fn(&mut Defaults) -> &mut bool| {
        button(
            id,
            &format!("{label}: {}", if value { "on" } else { "off" }),
            t,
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
        ));
    pane = pane.child(toggle(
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
    for (i, label) in [
        "Minimum word length",
        "Characters before hyphen",
        "Characters after hyphen",
        "Consecutive hyphenated lines",
        "Maximum image size (none, profile or WIDTHxHEIGHT)",
        "Maximum chapter size (KiB, 0 for unlimited)",
    ]
    .into_iter()
    .enumerate()
    {
        if i < 4 && (!prefs.kepub_affect_hyphenation || prefs.kepub_disable_hyphenation) {
            continue;
        }
        pane = pane.child(muted(label, t)).child(
            text_input(&edit.fields[i], rune::tok::type_::BODY)
                .key(format!("kepub-option-{i}"))
                .label(label)
                .single_line()
                .w_full()
                .h(30.)
                .px(8.)
                .radius(4.)
                .color(t.text)
                .fill(t.bg)
                .border(1., t.card_border)
                .on_edit(move |s: &mut State| &mut s.kepub_editor.as_mut().unwrap().fields[i]),
        );
    }
    pane.child(
        row()
            .gap(5.)
            .child(button(
                "kepub-options-save",
                "Save settings",
                t,
                ready,
                |s, _| {
                    if let Some(edit) = &s.kepub_editor {
                        match edit.save() {
                            Ok(()) => {
                                s.kepub_editor = None;
                                s.message = "Saved Kobo conversion settings".into();
                            }
                            Err(e) => s.message = e.to_string(),
                        }
                    }
                },
            ))
            .child(button(
                "kepub-options-cancel",
                "Cancel",
                t,
                ready,
                |s, _| s.kepub_editor = None,
            )),
    )
}
