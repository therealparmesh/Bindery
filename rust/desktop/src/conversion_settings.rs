//! Rune desktop panel for Calibre's shared conversion pipeline preferences
//! (Look & Feel, Page Setup, Structure Detection, and Search & Replace).

use crate::{
    State,
    theme::Palette,
    ui::{button, chip_button, field_label, filled_button, heading, text_field},
};
use calibre_catalogue::conversion_preferences::Defaults;
use rune::{El, TextEdit, col, row};

pub struct Editor {
    prefs: Defaults,
    fields: [TextEdit; 9],
}

impl Editor {
    pub(crate) fn load() -> calibre_catalogue::Result<Self> {
        let prefs = Defaults::load()?;
        let lf = &prefs.look_and_feel;
        let ps = &prefs.page_setup;
        let sr = &prefs.search_replace;
        let fields = [
            TextEdit::new(lf.base_font_size.to_string()),
            TextEdit::new(lf.minimum_line_height.to_string()),
            TextEdit::new(lf.remove_paragraph_spacing_indent_size.to_string()),
            TextEdit::new(lf.insert_blank_line_size.to_string()),
            TextEdit::new(lf.filter_css.clone().unwrap_or_default()),
            TextEdit::new(lf.extra_css.clone().unwrap_or_default()),
            TextEdit::new(format!(
                "{},{},{},{}",
                ps.margin_top, ps.margin_right, ps.margin_bottom, ps.margin_left
            )),
            TextEdit::new(sr.sr1_search.clone().unwrap_or_default()),
            TextEdit::new(sr.sr1_replace.clone().unwrap_or_default()),
        ];
        Ok(Self { prefs, fields })
    }

    pub(crate) fn save(&self) -> calibre_catalogue::Result<()> {
        let mut prefs = self.prefs.clone();
        prefs.look_and_feel.base_font_size = parse_f64(&self.fields[0].text, "Base font size")?;
        prefs.look_and_feel.minimum_line_height =
            parse_f64(&self.fields[1].text, "Minimum line height")?;
        prefs.look_and_feel.remove_paragraph_spacing_indent_size =
            parse_f64(&self.fields[2].text, "Paragraph indent size")?;
        prefs.look_and_feel.insert_blank_line_size =
            parse_f64(&self.fields[3].text, "Blank line size")?;
        prefs.look_and_feel.filter_css = non_empty(&self.fields[4].text);
        prefs.look_and_feel.extra_css = non_empty(&self.fields[5].text);

        let margins: Vec<f64> = self.fields[6]
            .text
            .split(',')
            .map(|p| parse_f64(p, "Page margins (top,right,bottom,left)"))
            .collect::<calibre_catalogue::Result<Vec<_>>>()?;
        if margins.len() != 4 {
            return Err(
                "Enter four comma-separated page margins in pt (top, right, bottom, left).".into(),
            );
        }
        prefs.page_setup.margin_top = margins[0];
        prefs.page_setup.margin_right = margins[1];
        prefs.page_setup.margin_bottom = margins[2];
        prefs.page_setup.margin_left = margins[3];

        prefs.search_replace.sr1_search = non_empty(&self.fields[7].text);
        prefs.search_replace.sr1_replace = non_empty(&self.fields[8].text);
        prefs.save()
    }

    #[cfg(test)]
    pub(crate) fn prefs(&self) -> &Defaults {
        &self.prefs
    }
}

fn parse_f64(raw: &str, label: &str) -> calibre_catalogue::Result<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("{label} must be a valid number.").into())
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
            "Conversion settings (Look & Feel)",
            p,
            ready,
            |s, _| match Editor::load() {
                Ok(edit) => s.conversion_editor = Some(edit),
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let lf = &edit.prefs.look_and_feel;
    let st = &edit.prefs.structure;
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
                        if let Some(edit) = s.conversion_editor.as_ref() {
                            match edit.save() {
                                Ok(()) => {
                                    s.conversion_editor = None;
                                    s.message = "Saved conversion settings.".into();
                                }
                                Err(e) => s.message = e.to_string(),
                            }
                        }
                    },
                ))
                .child(button("conv-cancel", "Close", p, ready, |s, _| {
                    s.conversion_editor = None;
                })),
        )
        .child(chip_button(
            "conv-justification",
            &format!("Text justification: {}", lf.change_justification),
            lf.change_justification != "original",
            p,
            ready,
            |s, _| {
                if let Some(edit) = s.conversion_editor.as_mut() {
                    let j = &mut edit.prefs.look_and_feel.change_justification;
                    *j = match j.as_str() {
                        "original" => "left",
                        "left" => "justify",
                        _ => "original",
                    }
                    .into();
                }
            },
        ));

    type Toggle = fn(&mut Defaults) -> &mut bool;
    for (key, label, enabled, field) in [
        (
            "conv-disable-font-rescaling",
            "Disable font size rescaling",
            lf.disable_font_rescaling,
            (|p: &mut Defaults| &mut p.look_and_feel.disable_font_rescaling) as Toggle,
        ),
        (
            "conv-remove-spacing",
            "Remove spacing between paragraphs",
            lf.remove_paragraph_spacing,
            |p| &mut p.look_and_feel.remove_paragraph_spacing,
        ),
        (
            "conv-blank-line",
            "Insert blank line between paragraphs",
            lf.insert_blank_line,
            |p| &mut p.look_and_feel.insert_blank_line,
        ),
        (
            "conv-linearize-tables",
            "Linearize tables",
            lf.linearize_tables,
            |p| &mut p.look_and_feel.linearize_tables,
        ),
        (
            "conv-unsmarten",
            "Unsmarten punctuation",
            lf.unsmarten_punctuation,
            |p| &mut p.look_and_feel.unsmarten_punctuation,
        ),
        (
            "conv-smarten",
            "Smarten punctuation",
            lf.smarten_punctuation,
            |p| &mut p.look_and_feel.smarten_punctuation,
        ),
        (
            "conv-remove-fake-margins",
            "Remove fake margins",
            st.remove_fake_margins,
            |p| &mut p.structure.remove_fake_margins,
        ),
        (
            "conv-remove-first-image",
            "Remove first image",
            st.remove_first_image,
            |p| &mut p.structure.remove_first_image,
        ),
        (
            "conv-insert-jacket",
            "Insert metadata as jacket page",
            st.insert_metadata,
            |p| &mut p.structure.insert_metadata,
        ),
    ] {
        pane = pane.child(chip_button(
            key,
            &format!("{label}: {}", if enabled { "On" } else { "Off" }),
            enabled,
            p,
            ready,
            move |s, _| {
                if let Some(edit) = s.conversion_editor.as_mut() {
                    let v = field(&mut edit.prefs);
                    *v = !*v;
                    if *v {
                        if key == "conv-unsmarten" {
                            edit.prefs.look_and_feel.smarten_punctuation = false;
                        } else if key == "conv-smarten" {
                            edit.prefs.look_and_feel.unsmarten_punctuation = false;
                        }
                    }
                }
            },
        ));
    }

    for (i, label) in [
        "Base font size (pt, 0 for profile default)",
        "Minimum line height (%)",
        "Paragraph indent size (em, negative keeps existing)",
        "Blank line size (em)",
        "Filter CSS properties (e.g. color, font-family, margin)",
        "Extra CSS",
        "Page margins in pt (top, right, bottom, left)",
        "Search regex (SR1)",
        "Replace text (SR1)",
    ]
    .into_iter()
    .enumerate()
    {
        pane = pane.child(field_label(label, p)).child(text_field(
            &edit.fields[i],
            format!("conv-option-{i}"),
            label,
            "",
            p,
            ready,
            move |s: &mut State| &mut s.conversion_editor.as_mut().unwrap().fields[i],
        ));
    }

    pane
}
