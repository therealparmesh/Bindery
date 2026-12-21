//! Desktop panel for Bindery's active conversion preferences (`look_and_feel`,
//! `pdf_output`, and `search_replace` options applied by `ebook-rs`: smart punctuation,
//! paragraph spacing, EPUB optimization, extra CSS, PDF page layout, and text replacements).

use crate::{
    State, Update,
    theme::{self, Palette},
    ui::{button, field_label, filled_button, heading, text_field},
};
use bindery_catalogue::conversion_preferences::Defaults;
use rune::{El, TextEdit, col, row};
use rune_kit::{Field, NumberField, NumberFieldState};

pub struct Editor {
    prefs: Defaults,
    extra_css: TextEdit,
    pdf_width: NumberFieldState,
    pdf_height: NumberFieldState,
    pdf_margin: NumberFieldState,
    pdf_font: NumberFieldState,
    sr_rules: Vec<(TextEdit, TextEdit)>,
    sr_load_failed: bool,
}

fn opt_number_state(v: Option<f32>) -> NumberFieldState {
    NumberFieldState::new(v.and_then(|x| x.to_string().parse::<f64>().ok()))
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
    pub(crate) fn from_defaults(prefs: Defaults) -> Self {
        let extra_css = TextEdit::new(prefs.look_and_feel.extra_css.clone().unwrap_or_default());
        let pdf_width = opt_number_state(prefs.pdf_output.pdf_page_width);
        let pdf_height = opt_number_state(prefs.pdf_output.pdf_page_height);
        let pdf_margin = opt_number_state(prefs.pdf_output.pdf_margin);
        let pdf_font = opt_number_state(prefs.pdf_output.pdf_font_size);
        let (sr_rules, sr_load_failed) = match prefs.search_replace.rules() {
            Ok(rules) => (
                rules
                    .into_iter()
                    .map(|(pat, rep)| (TextEdit::new(pat), TextEdit::new(rep)))
                    .collect(),
                false,
            ),
            Err(_) => (Vec::new(), true),
        };
        Self {
            prefs,
            extra_css,
            pdf_width,
            pdf_height,
            pdf_margin,
            pdf_font,
            sr_rules,
            sr_load_failed,
        }
    }

    fn prepared(&self) -> Result<Defaults, String> {
        let mut prefs = self.prefs.clone();
        prefs.look_and_feel.extra_css = non_empty(&self.extra_css.text);
        prefs.pdf_output.pdf_page_width = parse_opt_pt(self.pdf_width.text(), "PDF page width")?;
        prefs.pdf_output.pdf_page_height = parse_opt_pt(self.pdf_height.text(), "PDF page height")?;
        prefs.pdf_output.pdf_margin = parse_opt_pt(self.pdf_margin.text(), "PDF margin")?;
        prefs.pdf_output.pdf_font_size = parse_opt_pt(self.pdf_font.text(), "PDF font size")?;
        let rules: Vec<(String, String)> = self
            .sr_rules
            .iter()
            .map(|(p, r)| (p.text.clone(), r.text.clone()))
            .filter(|(p, _)| !p.is_empty())
            .collect();
        if !self.sr_load_failed || !rules.is_empty() {
            prefs
                .search_replace
                .set_rules(rules)
                .map_err(|e| e.to_string())?;
            prefs.validate().map_err(|e| e.to_string())?;
        } else {
            prefs.pdf_output.validate().map_err(|e| e.to_string())?;
        }
        Ok(prefs)
    }

    pub(crate) fn page_preset(&self) -> Option<usize> {
        match (self.pdf_width.text().trim(), self.pdf_height.text().trim()) {
            ("", "") | ("612", "792") => Some(0),
            ("595.28", "841.89") | ("595", "842") => Some(1),
            ("432", "648") => Some(2),
            _ => None,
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

impl State {
    pub(crate) fn open_conversion_settings(&mut self) {
        self.run("Loading conversion settings…", || {
            let defaults = Defaults::load().map_err(|e| e.to_string())?;
            Ok(Update::ConversionEditorLoaded(Box::new(defaults)))
        });
    }
}

pub fn view(s: &State, p: Palette) -> El {
    let ready = !s.busy;
    let Some(edit) = &s.conversion_editor else {
        return row().child(button(
            "conversion-options",
            "Conversion settings",
            p,
            ready,
            |s, _| s.open_conversion_settings(),
        ));
    };
    let lf = &edit.prefs.look_and_feel;
    let mut pane = col()
        .key("conversion-editor")
        .w_full()
        .gap(10.)
        .child(heading("Default conversion settings", 16., p))
        .child(crate::theme::muted("Applies to all future conversions.", p));

    type Toggle = fn(&mut Defaults) -> &mut bool;
    for (key, label, hint, enabled, field) in [
        (
            "conv-remove-spacing",
            "Remove paragraph spacing",
            None,
            lf.remove_paragraph_spacing,
            (|p: &mut Defaults| &mut p.look_and_feel.remove_paragraph_spacing) as Toggle,
        ),
        (
            "conv-smarten",
            "Smarten punctuation",
            None,
            lf.smarten_punctuation,
            |p| &mut p.look_and_feel.smarten_punctuation,
        ),
        (
            "conv-optimize-epub",
            "Reduce EPUB file size",
            Some("Minify HTML and CSS, remove unused styles, and deduplicate assets."),
            lf.optimize_epub,
            |p| &mut p.look_and_feel.optimize_epub,
        ),
    ] {
        let toggle = crate::theme::switch_control(key, label, enabled, p, ready, move |s| {
            if let Some(edit) = s.conversion_editor.as_mut() {
                let v = field(&mut edit.prefs);
                *v = !*v;
            }
        });
        if let Some(hint) = hint {
            pane = pane.child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(toggle)
                    .child(crate::theme::muted(hint, p).w_full().min_w(0.)),
            );
        } else {
            pane = pane.child(toggle);
        }
    }

    let kit = theme::kit_ref(p);
    let pdf_presets = theme::segmented_control_opt(
        "conv-pdf-preset",
        "PDF page size",
        &["Letter", "A4", "6×9"],
        edit.page_preset(),
        p,
        ready,
        |s: &mut State, idx, _| {
            if let Some(ed) = s.conversion_editor.as_mut() {
                match idx {
                    0 => {
                        ed.pdf_width.set_value(None);
                        ed.pdf_height.set_value(None);
                    }
                    1 => {
                        ed.pdf_width.set_value(Some(595.28));
                        ed.pdf_height.set_value(Some(841.89));
                    }
                    2 => {
                        ed.pdf_width.set_value(Some(432.0));
                        ed.pdf_height.set_value(Some(648.0));
                    }
                    _ => {}
                }
            }
        },
    );

    struct PtFieldSpec {
        key: &'static str,
        label: &'static str,
        a11y_label: &'static str,
        placeholder: &'static str,
        min: f64,
        max: Option<f64>,
        lens: fn(&mut Editor) -> &mut NumberFieldState,
    }
    let pt_field = |state: &NumberFieldState, spec: PtFieldSpec| {
        let key = spec.key;
        let lens = spec.lens;
        let mut nf = NumberField::new(state)
            .label(spec.a11y_label)
            .placeholder(spec.placeholder)
            .step(1.0)
            .decimals(2)
            .width(None)
            .caret_color(p.primary)
            .disabled(!ready)
            .on_edit(move |s: &mut State| {
                if let Some(ed) = s.conversion_editor.as_mut() {
                    lens(ed)
                } else {
                    &mut s.scratch_number
                }
            })
            .on_focus_change(move |s: &mut State, focused, _| s.set_input_focus(key, focused));
        nf = match spec.max {
            Some(max) => nf.range(spec.min..=max),
            None => nf.min(spec.min),
        };
        Field::new()
            .label(format!("{} (pt)", spec.label))
            .control(nf.build(kit).key(key))
            .build(kit)
            .grow(1.)
            .min_w(104.)
    };

    pane.child(
        Field::new()
            .label("Custom stylesheet (CSS)")
            .control(text_field(
                &edit.extra_css,
                "conv-extra-css",
                "Custom stylesheet (CSS)",
                "e.g. p { text-indent: 1.2em; }",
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
            .build(kit),
    )
    .child(
        Field::new()
            .label("PDF page size preset")
            .control(pdf_presets)
            .build(kit),
    )
    .child(
        row()
            .w_full()
            .gap(8.)
            .flex_wrap()
            .child(pt_field(
                &edit.pdf_width,
                PtFieldSpec {
                    key: "conv-pdf-width",
                    label: "Width",
                    a11y_label: "PDF page width (pt)",
                    placeholder: "612",
                    min: 72.0,
                    max: None,
                    lens: |ed| &mut ed.pdf_width,
                },
            ))
            .child(pt_field(
                &edit.pdf_height,
                PtFieldSpec {
                    key: "conv-pdf-height",
                    label: "Height",
                    a11y_label: "PDF page height (pt)",
                    placeholder: "792",
                    min: 72.0,
                    max: None,
                    lens: |ed| &mut ed.pdf_height,
                },
            ))
            .child(pt_field(
                &edit.pdf_margin,
                PtFieldSpec {
                    key: "conv-pdf-margin",
                    label: "Margin",
                    a11y_label: "PDF margin (pt)",
                    placeholder: "54",
                    min: 0.0,
                    max: None,
                    lens: |ed| &mut ed.pdf_margin,
                },
            ))
            .child(pt_field(
                &edit.pdf_font,
                PtFieldSpec {
                    key: "conv-pdf-font",
                    label: "Font size",
                    a11y_label: "PDF font size (pt)",
                    placeholder: "11",
                    min: 1.0,
                    max: Some(100.0),
                    lens: |ed| &mut ed.pdf_font,
                },
            )),
    )
    .child({
        let mut sr_box = col().key("conv-sr-box").w_full().gap(8.).child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    field_label("Text replacements during conversion", p)
                        .grow(1.)
                        .min_w(0.)
                        .wrap(),
                )
                .child(button("conv-sr-add", "Add rule", p, ready, |s, _| {
                    if let Some(ed) = s.conversion_editor.as_mut() {
                        ed.sr_rules.push((TextEdit::new(""), TextEdit::new("")));
                    }
                })),
        );
        if edit.sr_load_failed && edit.sr_rules.is_empty() {
            sr_box = sr_box.child(
                crate::theme::muted(
                    "Existing search/replace rules could not be parsed and will be left unchanged unless you add a rule.",
                    p,
                )
                .w_full()
                .min_w(0.),
            );
        }
        for (idx, (pat, rep)) in edit.sr_rules.iter().enumerate() {
            sr_box = sr_box.child(
                row()
                    .key(format!("conv-sr-row-{idx}"))
                    .flex_wrap()
                    .w_full()
                    .padding(10.)
                    .radius(8.)
                    .fill(p.surface_container_low)
                    .border(1., p.outline_variant)
                    .items_end()
                    .gap(8.)
                    .child(
                        Field::new()
                            .label("Find")
                            .control(text_field(
                                pat,
                                format!("conv-sr-pat-{idx}"),
                                "Find",
                                "Text or regular expression to find",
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
                            ))
                            .build(kit)
                            .grow(1.)
                            .min_w(150.),
                    )
                    .child(
                        Field::new()
                            .label("Replace with")
                            .control(text_field(
                                rep,
                                format!("conv-sr-rep-{idx}"),
                                "Replace with",
                                "Replacement text",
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
                            ))
                            .build(kit)
                            .grow(1.)
                            .min_w(150.),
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
    .child(
        row()
            .gap(8.)
            .pt(4.)
            .child(button("conv-cancel", "Close", p, ready, |s, _| {
                s.conversion_editor = None;
            }))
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
                        Err(msg) => s.set_error(msg),
                    }
                },
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Runtime};

    #[test]
    fn borderless_pdf_margin_and_clean_a4_precision() {
        let mut prefs = Defaults::default();
        prefs.pdf_output.pdf_page_width = Some(595.28_f32);
        prefs.pdf_output.pdf_page_height = Some(841.89_f32);
        prefs.pdf_output.pdf_margin = Some(0.0_f32);
        prefs.pdf_output.pdf_font_size = Some(11.5_f32);

        let editor = Editor::from_defaults(prefs);
        assert_eq!(editor.page_preset(), Some(1));
        assert_eq!(editor.pdf_width.text(), "595.28");
        assert_eq!(editor.pdf_height.text(), "841.89");
        assert_eq!(editor.pdf_margin.text(), "0");
        assert_eq!(editor.pdf_font.text(), "11.5");

        let prepared = editor
            .prepared()
            .expect("borderless margin 0 and A4 dims must validate");
        assert_eq!(prepared.pdf_output.pdf_page_width, Some(595.28_f32));
        assert_eq!(prepared.pdf_output.pdf_margin, Some(0.0_f32));

        // Interactive NumberField in Rune allows stepping margin down to 0 (borderless) without clamping to 1.
        let mut state = State::default();
        let mut live_prefs = Defaults::default();
        live_prefs.pdf_output.pdf_margin = Some(1.0_f32);
        state.conversion_editor = Some(Editor::from_defaults(live_prefs));
        let mut rt = Runtime::new(
            state,
            |s, cx| view(s, crate::theme::palette(cx.system_dark())),
            (960., 700.),
            Env {
                scale: 1.,
                system_dark: false,
            },
        );
        rt.frame(0.5);
        let (x, y) = rt.find("conv-pdf-preset/segment1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
        let pdf = rt
            .state
            .conversion_editor
            .as_ref()
            .unwrap()
            .prepared()
            .unwrap()
            .pdf_output;
        assert_eq!(pdf.pdf_page_width, Some(595.28));
        assert_eq!(pdf.pdf_page_height, Some(841.89));
        let (mx, my) = rt.find("conv-pdf-margin").expect("missing conv-pdf-margin");
        rt.pointer_down(mx, my);
        rt.pointer_up(mx, my);
        rt.frame(0.5);
        rt.key(KeyEvent::from(Key::Down));
        rt.frame(0.5);
        let ed = rt.state.conversion_editor.as_ref().unwrap();
        assert_eq!(ed.pdf_margin.value(), Some(0.0));
        assert_eq!(ed.pdf_margin.text(), "0");
        assert_eq!(ed.prepared().unwrap().pdf_output.pdf_margin, Some(0.0));
    }

    #[test]
    fn unparseable_search_replace_is_preserved_when_saving_unrelated_settings() {
        let mut prefs = Defaults::default();
        prefs.search_replace.search_replace = Some("not-json".into());
        let mut editor = Editor::from_defaults(prefs);
        assert!(editor.sr_load_failed);
        editor.prefs.look_and_feel.smarten_punctuation = true;

        let prepared = editor
            .prepared()
            .expect("saving unrelated settings must preserve unparseable search_replace");
        assert!(prepared.look_and_feel.smarten_punctuation);
        assert_eq!(
            prepared.search_replace.search_replace.as_deref(),
            Some("not-json")
        );

        // Adding a rule replaces the unparseable raw value with validated rules.
        editor
            .sr_rules
            .push((TextEdit::new("foo"), TextEdit::new("bar")));
        let replaced = editor.prepared().unwrap();
        assert_eq!(
            replaced.search_replace.rules().unwrap(),
            vec![("foo".into(), "bar".into())]
        );
    }
}
