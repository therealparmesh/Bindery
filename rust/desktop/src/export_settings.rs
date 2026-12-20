use crate::{
    State, Update,
    theme::Palette,
    ui::{
        button, card, danger_button, filled_button, heading, headline, muted, section,
        status_banner, text_field, tonal_button, top_bar,
    },
};
use bindery_catalogue::{export::Options, plugboard};
use rune::{El, TextEdit, col, row};
use serde_json::Value;
use std::path::PathBuf;

type RuleRow = (TextEdit, TextEdit);
pub struct Editor {
    prefs: Options,
    fields: [TextEdit; 2],
    root: PathBuf,
    target: [TextEdit; 2],
    existing: Vec<(String, String, usize)>,
    rules: Option<Rules>,
}
struct Rules {
    format: String,
    device: String,
    expected: Value,
    rows: Vec<RuleRow>,
}

pub(crate) struct Loaded {
    root: PathBuf,
    prefs: Options,
    existing: Vec<(String, String, usize)>,
}

impl Loaded {
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.root
    }
}

impl Editor {
    pub fn open(s: &mut State) {
        if let Some(root) = s.root() {
            s.run("Loading export settings…", move || {
                let prefs = Options::desktop();
                let existing = existing_plugboards(&root);
                Ok(Update::ExportEditorLoaded(Loaded {
                    root,
                    prefs,
                    existing,
                }))
            });
        }
    }
    pub(crate) fn from_loaded(loaded: Loaded) -> Self {
        let fields = [&loaded.prefs.template, &loaded.prefs.formats].map(TextEdit::new);
        Self {
            prefs: loaded.prefs,
            fields,
            root: loaded.root,
            target: ["epub", "Save to disk"].map(TextEdit::new),
            existing: loaded.existing,
            rules: None,
        }
    }
    pub(crate) fn root_matches(&self, root: &std::path::Path) -> bool {
        self.root == root
    }
    fn load_rules(s: &mut State) {
        let Some(ed) = s.export_editor.as_ref() else {
            return;
        };
        let format = ed.target[0].text.trim().to_lowercase();
        let device = storage_destination(&ed.target[1].text);
        if format.is_empty() || device.is_empty() {
            s.set_error("Enter both format and destination.");
            return;
        }
        let root = ed.root.clone();
        s.clear_message();
        s.run("Loading metadata rules…", move || {
            let all = plugboard::for_library(&root).map_err(|e| e.to_string())?;
            let expected = all[&format][&device].clone();
            let rows = expected
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| {
                    (
                        x[0].as_str().unwrap_or_default().to_owned(),
                        x[1].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect();
            Ok(Update::PlugboardRulesLoaded(
                root, format, device, rows, expected,
            ))
        });
    }
    pub(crate) fn on_rules_loaded(
        &mut self,
        format: String,
        device: String,
        rows: Vec<(String, String)>,
        expected: Value,
    ) {
        self.rules = Some(Rules {
            format,
            device,
            expected,
            rows: rows
                .into_iter()
                .map(|(tpl, dest)| (TextEdit::new(tpl), TextEdit::new(dest)))
                .collect(),
        });
    }
    pub(crate) fn on_plugboards_saved(&mut self, existing: Vec<(String, String, usize)>) {
        self.rules = None;
        self.existing = existing;
    }
}

fn existing_plugboards(root: &std::path::Path) -> Vec<(String, String, usize)> {
    let Ok(all) = plugboard::for_library(root) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(by_fmt) = all.as_object() {
        for (fmt, devices) in by_fmt {
            if let Some(by_dev) = devices.as_object() {
                for (dev, list) in by_dev {
                    let count = list.as_array().map_or(0, Vec::len);
                    if count > 0 {
                        rows.push((fmt.clone(), dev.clone(), count));
                    }
                }
            }
        }
    }
    rows
}

fn display_destination(dev: &str) -> &str {
    match dev {
        "save_to_disk" => "Save to disk",
        "SMART_DEVICE_APP" => "Wireless reader",
        "any device" => "Any reader",
        other => other,
    }
}

fn storage_destination(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.eq_ignore_ascii_case("Save to disk") {
        "save_to_disk".to_owned()
    } else if trimmed.eq_ignore_ascii_case("Wireless reader") {
        "SMART_DEVICE_APP".to_owned()
    } else if trimmed.eq_ignore_ascii_case("Any reader") {
        "any device".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn view(s: &State, e: &Editor, p: Palette) -> El {
    let busy = s.busy;
    let kit = crate::theme::kit_ref(p);
    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline("Export settings", p).grow(1.))
        .child(button("close-export-prefs", "Close", p, !busy, |s, _| {
            s.export_editor = None;
            s.focused_inputs.clear();
        }));

    let mut content = col().gap(16.);

    if let Some(r) = &e.rules {
        let mut rules_card = card(p)
            .key("export-rules-card")
            .padding(20.)
            .gap(12.)
            .child(
                heading(
                    format!(
                        "Metadata rules for {} ({})",
                        r.format,
                        display_destination(&r.device)
                    ),
                    17.,
                    p,
                )
                .wrap(),
            )
            .child(muted(
                format!(
                    "Supported destination fields: {}",
                    plugboard::DESTINATIONS.join(", ")
                ),
                p,
            ));
        if r.rows.is_empty() {
            rules_card = rules_card.child(muted(
                "No rules configured yet. Choose Add rule below to create one.",
                p,
            ));
        }
        for (i, (template, dest)) in r.rows.iter().enumerate() {
            rules_card = rules_card.child(
                crate::theme::inset_panel(p)
                    .padding(14.)
                    .gap(10.)
                    .child(
                        row()
                            .w_full()
                            .gap(12.)
                            .child(
                                rune_kit::Field::new()
                                    .label("Source template")
                                    .control(text_field(
                                        template,
                                        format!("rule-template-{i}"),
                                        "Source template",
                                        "e.g. {series}{series_index:0>2s| - | - }{title}",
                                        p,
                                        !busy,
                                        move |s: &mut State| {
                                            if let Some(row) = s
                                                .export_editor
                                                .as_mut()
                                                .and_then(|e| e.rules.as_mut())
                                                .and_then(|r| r.rows.get_mut(i))
                                            {
                                                &mut row.0
                                            } else {
                                                &mut s.scratch_edit
                                            }
                                        },
                                    ))
                                    .build(kit)
                                    .grow(2.)
                                    .min_w(0.),
                            )
                            .child(
                                rune_kit::Field::new()
                                    .label("Destination field")
                                    .control(text_field(
                                        dest,
                                        format!("rule-field-{i}"),
                                        "Destination field",
                                        "e.g. title, authors, tags",
                                        p,
                                        !busy,
                                        move |s: &mut State| {
                                            if let Some(row) = s
                                                .export_editor
                                                .as_mut()
                                                .and_then(|e| e.rules.as_mut())
                                                .and_then(|r| r.rows.get_mut(i))
                                            {
                                                &mut row.1
                                            } else {
                                                &mut s.scratch_edit
                                            }
                                        },
                                    ))
                                    .build(kit)
                                    .grow(1.)
                                    .min_w(0.),
                            ),
                    )
                    .child(row().child(danger_button(
                        &format!("remove-rule-{i}"),
                        "Remove rule",
                        p,
                        !busy,
                        false,
                        move |s, _| {
                            if let Some(rules) =
                                s.export_editor.as_mut().and_then(|e| e.rules.as_mut())
                                && i < rules.rows.len()
                            {
                                rules.rows.remove(i);
                            }
                        },
                    ))),
            );
        }
        rules_card = rules_card.child(
            row()
                .w_full()
                .gap(8.)
                .pt(4.)
                .child(tonal_button("add-rule", "Add rule", p, !busy, |s, _| {
                    if let Some(rules) = s.export_editor.as_mut().and_then(|e| e.rules.as_mut()) {
                        rules.rows.push((TextEdit::new(""), TextEdit::new("title")));
                    }
                }))
                .child(rune::el().grow(1.))
                .child(button("cancel-rules", "Cancel", p, !busy, |s, _| {
                    if let Some(ed) = s.export_editor.as_mut() {
                        ed.rules = None;
                    }
                }))
                .child(filled_button(
                    "save-rules",
                    "Save rules",
                    p,
                    !busy,
                    |s, _| {
                        let Some(ed) = s.export_editor.as_ref() else {
                            return;
                        };
                        let Some(r) = &ed.rules else { return };
                        let root = ed.root.clone();
                        let format = r.format.clone();
                        let device = r.device.clone();
                        let expected = r.expected.clone();
                        let rows: Vec<(String, String)> = r
                            .rows
                            .iter()
                            .map(|(a, b)| (a.text.to_string(), b.text.trim().to_lowercase()))
                            .collect();
                        s.run("Saving metadata rules…", move || {
                            plugboard::save(&root, &format, &device, &expected, rows)
                                .map_err(|e| e.to_string())?;
                            Ok(Update::PlugboardsSaved(existing_plugboards(&root)))
                        });
                    },
                )),
        );
        content = content.child(rules_card);
    } else {
        type Flag = fn(&mut Options) -> &mut bool;
        let flags: [(&str, bool, Flag); 4] = [
            ("Update embedded metadata", e.prefs.update, |o| {
                &mut o.update
            }),
            ("Save cover image", e.prefs.cover, |o| &mut o.cover),
            ("Save companion metadata file (.opf)", e.prefs.opf, |o| {
                &mut o.opf
            }),
            (
                "Use plain English letters in filenames (remove accents)",
                e.prefs.asciiize,
                |o| &mut o.asciiize,
            ),
        ];
        let mut toggles = row().w_full().gap(12.).flex_wrap();
        for (i, (label, value, field)) in flags.into_iter().enumerate() {
            toggles = toggles.child(crate::theme::switch_control(
                format!("export-flag-{i}"),
                label,
                value,
                p,
                !busy,
                move |s| {
                    if let Some(ed) = s.export_editor.as_mut() {
                        let v = field(&mut ed.prefs);
                        *v = !*v;
                    }
                },
            ));
        }
        let save_card = card(p)
            .key("export-save-card")
            .padding(20.)
            .gap(12.)
            .child(heading("Export to folder", 17., p))
            .child(muted(
                "Control file naming, companion files, and embedded metadata updates when exporting books.",
                p,
            ))
            .child(
                rune_kit::Field::new()
                    .label("Filename template")
                    .control(text_field(
                        &e.fields[0],
                        "export-pref-0",
                        "Filename template",
                        "{author_sort}/{title}/{title} - {authors}",
                        p,
                        !busy,
                        |s: &mut State| {
                            if let Some(ed) = s.export_editor.as_mut() {
                                &mut ed.fields[0]
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    ))
                    .build(kit),
            )
            .child(
                rune_kit::Field::new()
                    .label("Formats to export")
                    .control(text_field(
                        &e.fields[1],
                        "export-pref-1",
                        "Formats to export",
                        "all, or e.g. epub, pdf",
                        p,
                        !busy,
                        |s: &mut State| {
                            if let Some(ed) = s.export_editor.as_mut() {
                                &mut ed.fields[1]
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    ))
                    .build(kit),
            )
            .child(section("Export options", p))
            .child(toggles)
            .child(row().pt(4.).child(filled_button(
                "save-export-prefs",
                "Save export settings",
                p,
                !busy,
                |s, _| {
                    let Some(ed) = s.export_editor.as_mut() else {
                        return;
                    };
                    ed.prefs.template = ed.fields[0].text.to_string();
                    ed.prefs.formats = ed.fields[1].text.to_string();
                    let prefs = ed.prefs.clone();
                    s.run("Saving export settings…", move || {
                        prefs.save_desktop().map_err(|e| e.to_string())?;
                        Ok(Update::ExportPrefsSaved)
                    });
                },
            )));

        let mut plugboard_card = card(p)
            .key("export-plugboard-card")
            .padding(20.)
            .gap(12.)
            .child(heading("Export metadata rules", 17., p))
            .child(muted(
                "Rewrite fields like title or series automatically when exporting or sending to a reader.",
                p,
            ));
        if e.existing.is_empty() {
            plugboard_card =
                plugboard_card.child(muted("No saved metadata rules in this library yet.", p));
        } else {
            let mut saved_row = row().w_full().gap(6.).flex_wrap();
            for (i, (fmt, dev, count)) in e.existing.iter().enumerate() {
                let f = fmt.clone();
                let d = dev.clone();
                let label = format!(
                    "{fmt} for {} ({})",
                    display_destination(dev),
                    crate::theme::plural(*count, "rule", "rules")
                );
                saved_row = saved_row.child(
                    crate::theme::value_button(&label)
                        .variant(rune_kit::ButtonVariant::Outline)
                        .disabled(busy)
                        .on_press(move |s: &mut State| {
                            if let Some(ed) = s.export_editor.as_mut() {
                                ed.target =
                                    [TextEdit::new(&f), TextEdit::new(display_destination(&d))];
                            }
                            Editor::load_rules(s);
                        })
                        .build(crate::theme::kit_ref(p))
                        .max_w_full()
                        .key(format!("existing-plugboard-{i}")),
                );
            }
            plugboard_card = plugboard_card
                .child(section("Saved rules in this library", p))
                .child(saved_row);
        }
        let mut dest_presets = row().w_full().gap(6.).center_y().flex_wrap();
        for (preset_key, preset_label, preset_val) in [
            ("rule-preset-disk", "Save to disk", "save_to_disk"),
            (
                "rule-preset-wireless",
                "Wireless reader",
                "SMART_DEVICE_APP",
            ),
            ("rule-preset-any", "Any reader", "any device"),
        ] {
            let active = storage_destination(&e.target[1].text) == preset_val;
            dest_presets = dest_presets.child(
                rune_kit::Button::new(preset_label)
                    .variant(if active {
                        rune_kit::ButtonVariant::Neutral
                    } else {
                        rune_kit::ButtonVariant::Outline
                    })
                    .control_size(rune_kit::ControlSize::Small)
                    .pressed(active)
                    .disabled(busy)
                    .on_press(move |s: &mut State| {
                        if let Some(ed) = s.export_editor.as_mut() {
                            ed.target[1] = TextEdit::new(preset_label);
                        }
                    })
                    .build(kit)
                    .key(preset_key),
            );
        }
        plugboard_card = plugboard_card
            .child(
                row()
                    .w_full()
                    .gap(12.)
                    .items_start()
                    .flex_wrap()
                    .child(
                        rune_kit::Field::new()
                            .label("Format")
                            .control(text_field(
                                &e.target[0],
                                "rule-target-0",
                                "Format",
                                "e.g. epub, kepub, or any format",
                                p,
                                !busy,
                                |s: &mut State| {
                                    if let Some(ed) = s.export_editor.as_mut() {
                                        &mut ed.target[0]
                                    } else {
                                        &mut s.scratch_edit
                                    }
                                },
                            ))
                            .build(kit)
                            .grow(1.)
                            .min_w(220.),
                    )
                    .child(
                        col()
                            .grow(1.)
                            .min_w(220.)
                            .gap(8.)
                            .child(
                                rune_kit::Field::new()
                                    .label("Destination")
                                    .control(text_field(
                                        &e.target[1],
                                        "rule-target-1",
                                        "Destination",
                                        "e.g. Save to disk, Wireless reader, or Any reader",
                                        p,
                                        !busy,
                                        |s: &mut State| {
                                            if let Some(ed) = s.export_editor.as_mut() {
                                                &mut ed.target[1]
                                            } else {
                                                &mut s.scratch_edit
                                            }
                                        },
                                    ))
                                    .build(kit),
                            )
                            .child(dest_presets),
                    ),
            )
            .child(row().child(tonal_button(
                "edit-rules",
                "Edit rules",
                p,
                !busy,
                |s, _| Editor::load_rules(s),
            )));
        content = content.child(save_card).child(plugboard_card);
    }

    let mut root = col()
        .key("screen-export")
        .fill(p.surface)
        .w_full()
        .h_full()
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if crate::ui::is_plain_escape(k) {
                if let Some(ed) = s.export_editor.as_mut()
                    && ed.rules.is_some()
                {
                    ed.rules = None;
                    return true;
                }
                s.export_editor = None;
                s.focused_inputs.clear();
                return true;
            }
            false
        })
        .child(top_bar(bar, p))
        .child(crate::theme::scroll_page(
            "export-settings-scroll",
            content,
            920.,
            p,
        ));
    if !s.message.is_empty() {
        root = root.child(
            row()
                .key("export-status")
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.message_level, busy, p)),
        );
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_labels_round_trip_with_calibre_tokens() {
        for (raw, friendly) in [
            ("save_to_disk", "Save to disk"),
            ("SMART_DEVICE_APP", "Wireless reader"),
            ("any device", "Any reader"),
        ] {
            assert_eq!(display_destination(raw), friendly);
            assert_eq!(storage_destination(friendly), raw);
            assert_eq!(storage_destination(raw), raw);
        }
        assert_eq!(display_destination("KOBOTOUCH"), "KOBOTOUCH");
        assert_eq!(storage_destination("KOBOTOUCH"), "KOBOTOUCH");
    }
}
