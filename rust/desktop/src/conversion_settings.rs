//! Desktop panel for Bindery's active conversion preferences (`look_and_feel`
//! and `pdf_output` options applied by `ebook-rs`: smart punctuation, paragraph spacing,
//! EPUB optimization, extra CSS, and PDF page layout).

use crate::{
    State, Update,
    theme::Palette,
    ui::{button, field_label, filled_button, heading, segmented_control, text_field},
};
use bindery_catalogue::conversion_preferences::Defaults;
use rune::{El, TextEdit, col, row};

pub struct Editor {
    prefs: Defaults,
    extra_css: TextEdit,
    pdf_width: TextEdit,
    pdf_height: TextEdit,
    pdf_margin: TextEdit,
    pdf_font: TextEdit,
    sr_rules: Vec<(TextEdit, TextEdit)>,
}

fn fmt_opt_pt(v: Option<f32>) -> String {
    match v {
        Some(n) if (n.fract()).abs() < 1e-4 => format!("{}", n.round() as i32),
        Some(n) => format!("{n:.1}"),
        None => String::new(),
    }
}

fn parse_opt_pt(raw: &str, name: &str) -> Result<Option<f32>, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<f32>()
        .map(Some)
        .map_err(|_| format!("{name} must be a number in points."))
}

impl Editor {
    pub(crate) fn load() -> bindery_catalogue::Result<Self> {
        let prefs = Defaults::load()?;
        let extra_css = TextEdit::new(prefs.look_and_feel.extra_css.clone().unwrap_or_default());
        let pdf_width = TextEdit::new(fmt_opt_pt(prefs.pdf_output.pdf_page_width));
        let pdf_height = TextEdit::new(fmt_opt_pt(prefs.pdf_output.pdf_page_height));
        let pdf_margin = TextEdit::new(fmt_opt_pt(prefs.pdf_output.pdf_margin));
        let pdf_font = TextEdit::new(fmt_opt_pt(prefs.pdf_output.pdf_font_size));
        let sr_rules = prefs
            .search_replace
            .rules()
            .unwrap_or_default()
            .into_iter()
            .map(|(pat, rep)| (TextEdit::new(pat), TextEdit::new(rep)))
            .collect();
        Ok(Self {
            prefs,
            extra_css,
            pdf_width,
            pdf_height,
            pdf_margin,
            pdf_font,
            sr_rules,
        })
    }

    fn prepared(&self) -> Result<Defaults, String> {
        let mut prefs = self.prefs.clone();
        prefs.look_and_feel.extra_css = non_empty(&self.extra_css.text);
        prefs.pdf_output.pdf_page_width = parse_opt_pt(&self.pdf_width.text, "PDF page width")?;
        prefs.pdf_output.pdf_page_height = parse_opt_pt(&self.pdf_height.text, "PDF page height")?;
        prefs.pdf_output.pdf_margin = parse_opt_pt(&self.pdf_margin.text, "PDF margin")?;
        prefs.pdf_output.pdf_font_size = parse_opt_pt(&self.pdf_font.text, "PDF font size")?;
        let rules: Vec<(String, String)> = self
            .sr_rules
            .iter()
            .map(|(p, r)| (p.text.clone(), r.text.clone()))
            .filter(|(p, _)| !p.is_empty())
            .collect();
        prefs
            .search_replace
            .set_rules(rules)
            .map_err(|e| e.to_string())?;
        prefs.validate().map_err(|e| e.to_string())?;
        Ok(prefs)
    }

    fn page_preset(&self) -> usize {
        let w = self.pdf_width.text.trim();
        let h = self.pdf_height.text.trim();
        if (w.is_empty() && h.is_empty()) || (w == "612" && h == "792") {
            0
        } else if w == "595" && h == "842" {
            1
        } else if w == "432" && h == "648" {
            2
        } else {
            3
        }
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
        .gap(8.)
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
                        let Some(res) = s.conversion_editor.as_ref().map(Editor::prepared) else {
                            return;
                        };
                        match res {
                            Ok(prefs) => {
                                s.run("Saving conversion settings…", move || {
                                    prefs.save().map_err(|e| e.to_string())?;
                                    Ok(Update::ConversionSettingsSaved)
                                });
                            }
                            Err(msg) => s.message = msg,
                        }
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
        (
            "conv-optimize-epub",
            "Optimize EPUB output (minify & deduplicate assets)",
            lf.optimize_epub,
            |p| &mut p.look_and_feel.optimize_epub,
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

    let pdf_presets = segmented_control(
        "conv-pdf-preset",
        "PDF page size",
        &["Letter", "A4", "6×9 Trade", "Custom"],
        edit.page_preset(),
        p,
        ready,
        |s, idx, _| {
            if let Some(ed) = s.conversion_editor.as_mut() {
                match idx {
                    0 => {
                        ed.pdf_width = TextEdit::new("");
                        ed.pdf_height = TextEdit::new("");
                    }
                    1 => {
                        ed.pdf_width = TextEdit::new("595");
                        ed.pdf_height = TextEdit::new("842");
                    }
                    2 => {
                        ed.pdf_width = TextEdit::new("432");
                        ed.pdf_height = TextEdit::new("648");
                    }
                    _ => {}
                }
            }
        },
    );

    pane.child(field_label("Extra CSS", p))
        .child(text_field(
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
        .child(field_label("PDF layout (points)", p))
        .child(pdf_presets)
        .child(
            row()
                .w_full()
                .gap(8.)
                .child(
                    col()
                        .grow(1.)
                        .gap(4.)
                        .child(field_label("Width", p))
                        .child(text_field(
                            &edit.pdf_width,
                            "conv-pdf-width",
                            "PDF page width (pt)",
                            "612",
                            p,
                            ready,
                            |s: &mut State| {
                                if let Some(ed) = s.conversion_editor.as_mut() {
                                    &mut ed.pdf_width
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        )),
                )
                .child(
                    col()
                        .grow(1.)
                        .gap(4.)
                        .child(field_label("Height", p))
                        .child(text_field(
                            &edit.pdf_height,
                            "conv-pdf-height",
                            "PDF page height (pt)",
                            "792",
                            p,
                            ready,
                            |s: &mut State| {
                                if let Some(ed) = s.conversion_editor.as_mut() {
                                    &mut ed.pdf_height
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        )),
                )
                .child(
                    col()
                        .grow(1.)
                        .gap(4.)
                        .child(field_label("Margin", p))
                        .child(text_field(
                            &edit.pdf_margin,
                            "conv-pdf-margin",
                            "PDF margin (pt)",
                            "54",
                            p,
                            ready,
                            |s: &mut State| {
                                if let Some(ed) = s.conversion_editor.as_mut() {
                                    &mut ed.pdf_margin
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        )),
                )
                .child(
                    col()
                        .grow(1.)
                        .gap(4.)
                        .child(field_label("Font size", p))
                        .child(text_field(
                            &edit.pdf_font,
                            "conv-pdf-font",
                            "PDF font size (pt)",
                            "11",
                            p,
                            ready,
                            |s: &mut State| {
                                if let Some(ed) = s.conversion_editor.as_mut() {
                                    &mut ed.pdf_font
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        )),
                ),
        )
        .child({
            let mut sr_box = col().key("conv-sr-box").w_full().gap(6.).child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(field_label("Search & replace regex rules", p).grow(1.))
                    .child(button("conv-sr-add", "+ Add rule", p, ready, |s, _| {
                        if let Some(ed) = s.conversion_editor.as_mut() {
                            ed.sr_rules.push((TextEdit::new(""), TextEdit::new("")));
                        }
                    })),
            );
            for (idx, (pat, rep)) in edit.sr_rules.iter().enumerate() {
                sr_box = sr_box.child(
                    row()
                        .key(format!("conv-sr-row-{idx}"))
                        .w_full()
                        .center_y()
                        .gap(6.)
                        .child(
                            text_field(
                                pat,
                                format!("conv-sr-pat-{idx}"),
                                "Search regex",
                                "Search regex…",
                                p,
                                ready,
                                move |s: &mut State| {
                                    if let Some(ed) = s.conversion_editor.as_mut()
                                        && let Some((p_edit, _)) = ed.sr_rules.get_mut(idx)
                                    {
                                        p_edit
                                    } else {
                                        &mut s.scratch_edit
                                    }
                                },
                            )
                            .grow(1.),
                        )
                        .child(
                            text_field(
                                rep,
                                format!("conv-sr-rep-{idx}"),
                                "Replacement",
                                "Replacement (\\1 supported)…",
                                p,
                                ready,
                                move |s: &mut State| {
                                    if let Some(ed) = s.conversion_editor.as_mut()
                                        && let Some((_, r_edit)) = ed.sr_rules.get_mut(idx)
                                    {
                                        r_edit
                                    } else {
                                        &mut s.scratch_edit
                                    }
                                },
                            )
                            .grow(1.),
                        )
                        .child(button(
                            &format!("conv-sr-del-{idx}"),
                            "Remove",
                            p,
                            ready,
                            move |s, _| {
                                if let Some(ed) = s.conversion_editor.as_mut()
                                    && idx < ed.sr_rules.len()
                                {
                                    ed.sr_rules.remove(idx);
                                }
                            },
                        )),
                );
            }
            sr_box
        })
}
