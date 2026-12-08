use crate::{
    State, Update,
    theme::Palette,
    ui::{
        button, card, danger_button, filled_button, heading, headline, muted, section,
        status_banner, text_field, tonal_button, top_bar,
    },
};
use bindery_catalogue::{export::Options, plugboard};
use rune::{El, ScrollSpec, TextEdit, col, row};
use rune_kit::ScrollBar;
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
    message: String,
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
            target: ["epub", "save_to_disk"].map(TextEdit::new),
            existing: loaded.existing,
            rules: None,
            message: String::new(),
        }
    }
    pub(crate) fn root_matches(&self, root: &std::path::Path) -> bool {
        self.root == root
    }
    fn load_rules(s: &mut State) {
        let Some(ed) = s.export_editor.as_mut() else {
            return;
        };
        let format = ed.target[0].text.trim().to_lowercase();
        let device = ed.target[1].text.trim().to_owned();
        if format.is_empty() || device.is_empty() {
            ed.message = "Enter both format and destination.".into();
            return;
        }
        let root = ed.root.clone();
        ed.message.clear();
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
        self.message.clear();
    }
    pub(crate) fn on_prefs_saved(&mut self) {
        self.message = "Saved export settings.".into();
    }
    pub(crate) fn on_plugboards_saved(&mut self, existing: Vec<(String, String, usize)>) {
        self.rules = None;
        self.existing = existing;
        self.message = "Saved the metadata rules for this library.".into();
    }
    pub(crate) fn set_message(&mut self, msg: String) {
        self.message = msg;
    }
    pub(crate) fn clear_message(&mut self) {
        self.message.clear();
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

pub fn view(e: &Editor, busy: bool, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline("Export settings", p).grow(1.))
        .child(button("close-export-prefs", "Close", p, !busy, |s, _| {
            s.export_editor = None
        }));

    let mut content = col().w(920.).gap(16.);

    if let Some(r) = &e.rules {
        let mut rules_card = card(p)
            .key("export-rules-card")
            .padding(20.)
            .gap(12.)
            .child(heading(
                format!("Metadata plugboard rules · {} → {}", r.format, r.device),
                17.,
                p,
            ))
            .child(muted(
                format!(
                    "Supported destination fields: {}",
                    plugboard::DESTINATIONS.join(", ")
                ),
                p,
            ));
        if r.rows.is_empty() {
            rules_card = rules_card.child(muted(
                "No plugboard rules configured yet. Choose Add rule below to create one.",
                p,
            ));
        }
        for (i, (template, dest)) in r.rows.iter().enumerate() {
            rules_card = rules_card.child(
                col()
                    .w_full()
                    .padding(14.)
                    .gap(10.)
                    .radius(10.)
                    .fill(p.surface_container)
                    .border(1., p.outline_variant)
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
                                        "",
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
                                        "",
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
                .gap(8.)
                .pt(4.)
                .child(tonal_button("add-rule", "Add rule", p, !busy, |s, _| {
                    if let Some(rules) = s.export_editor.as_mut().and_then(|e| e.rules.as_mut()) {
                        rules.rows.push((TextEdit::new(""), TextEdit::new("title")));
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
                ))
                .child(button("cancel-rules", "Cancel", p, !busy, |s, _| {
                    if let Some(ed) = s.export_editor.as_mut() {
                        ed.rules = None;
                    }
                })),
        );
        content = content.child(rules_card);
    } else {
        type Flag = fn(&mut Options) -> &mut bool;
        let flags: [(&str, bool, Flag); 4] = [
            ("Update embedded metadata", e.prefs.update, |o| {
                &mut o.update
            }),
            ("Save cover image", e.prefs.cover, |o| &mut o.cover),
            ("Save metadata OPF file", e.prefs.opf, |o| &mut o.opf),
            ("Convert filenames to ASCII", e.prefs.asciiize, |o| {
                &mut o.asciiize
            }),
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
            .child(heading("Save to disk preferences", 17., p))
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
                        "",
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
                    .label("Formats (all or comma-separated)")
                    .control(text_field(
                        &e.fields[1],
                        "export-pref-1",
                        "Formats (all or comma-separated)",
                        "",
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
            .child(heading("Metadata plugboards", 17., p))
            .child(muted(
                "Transform metadata fields when exporting or transferring books. Enter a format (e.g. epub or any format) and destination (e.g. save_to_disk, SMART_DEVICE_APP, or any device).",
                p,
            ));
        if e.existing.is_empty() {
            plugboard_card = plugboard_card.child(muted(
                "No saved metadata plugboards in this library yet.",
                p,
            ));
        } else {
            let mut saved_row = row().w_full().gap(6.).flex_wrap();
            for (i, (fmt, dev, count)) in e.existing.iter().enumerate() {
                let f = fmt.clone();
                let d = dev.clone();
                let label = format!(
                    "{fmt} → {dev} ({})",
                    crate::theme::plural(*count, "rule", "rules")
                );
                saved_row = saved_row.child(
                    rune_kit::Button::new(&label)
                        .variant(rune_kit::ButtonVariant::Outline)
                        .control_size(rune_kit::ControlSize::Small)
                        .disabled(busy)
                        .on_press(move |s: &mut State| {
                            if let Some(ed) = s.export_editor.as_mut() {
                                ed.target = [TextEdit::new(&f), TextEdit::new(&d)];
                            }
                            Editor::load_rules(s);
                        })
                        .build(crate::theme::kit_ref(p))
                        .key(format!("existing-plugboard-{i}")),
                );
            }
            plugboard_card = plugboard_card
                .child(section("Saved plugboards in this library", p))
                .child(saved_row);
        }
        plugboard_card = plugboard_card
            .child(
                row()
                    .w_full()
                    .gap(12.)
                    .child(
                        rune_kit::Field::new()
                            .label("Format")
                            .control(text_field(
                                &e.target[0],
                                "rule-target-0",
                                "Format",
                                "",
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
                            .min_w(0.),
                    )
                    .child(
                        rune_kit::Field::new()
                            .label("Destination")
                            .control(text_field(
                                &e.target[1],
                                "rule-target-1",
                                "Destination",
                                "",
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
                            .build(kit)
                            .grow(1.)
                            .min_w(0.),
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

    if !e.message.is_empty() {
        content = content.child(
            row()
                .key("export-status")
                .w_full()
                .child(status_banner(&e.message, busy, p)),
        );
    }

    col()
        .key("screen-export")
        .fill(p.surface)
        .w_full()
        .h_full()
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if matches!(k.key, rune::Key::Escape) {
                if let Some(ed) = s.export_editor.as_mut()
                    && ed.rules.is_some()
                {
                    ed.rules = None;
                    return true;
                }
                s.export_editor = None;
                return true;
            }
            false
        })
        .child(top_bar(bar, p))
        .child(
            col()
                .key("export-settings-scroll")
                .w_full()
                .grow(1.)
                .min_h(0.)
                .padding(20.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    row()
                        .w_full()
                        .shrink_by(0.)
                        .child(rune::el().grow(1.))
                        .child(content)
                        .child(rune::el().grow(1.)),
                )
                .scroll_bar(kit),
        )
}
