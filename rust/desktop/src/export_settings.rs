use crate::{
    State,
    ui::{button, heading, muted},
};
use calibre_catalogue::{export::Options, plugboard};
use rune::{
    El, ScrollSpec, TextEdit, col, row, text_input,
    tok::{Theme, type_},
};
use serde_json::Value;
use std::path::PathBuf;

type Field = (TextEdit, TextEdit);
pub struct Editor {
    prefs: Options,
    fields: [TextEdit; 3],
    root: PathBuf,
    target: [TextEdit; 2],
    rules: Option<Rules>,
    message: String,
}
struct Rules {
    format: String,
    device: String,
    expected: Value,
    rows: Vec<Field>,
}

impl Editor {
    pub fn open(s: &mut State) {
        if let Some(root) = s.root() {
            let prefs = Options::desktop();
            let fields = [&prefs.template, &prefs.formats, &prefs.timefmt].map(TextEdit::new);
            s.export_editor = Some(Self {
                prefs,
                fields,
                root,
                target: ["epub", "save_to_disk"].map(TextEdit::new),
                rules: None,
                message: String::new(),
            });
        }
    }
    fn load_rules(&mut self) -> calibre_catalogue::Result<()> {
        let format = self.target[0].text.trim().to_lowercase();
        let device = self.target[1].text.trim().to_owned();
        if format.is_empty() || device.is_empty() {
            return Err("Enter the format and destination".into());
        }
        let all = plugboard::for_library(&self.root)?;
        let expected = all[&format][&device].clone();
        let rows = expected
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| {
                (
                    TextEdit::new(x[0].as_str().unwrap_or_default()),
                    TextEdit::new(x[1].as_str().unwrap_or_default()),
                )
            })
            .collect();
        self.rules = Some(Rules {
            format,
            device,
            expected,
            rows,
        });
        self.message.clear();
        Ok(())
    }
    fn save_rules(&mut self) -> calibre_catalogue::Result<()> {
        if let Some(r) = &self.rules {
            let rows = r
                .rows
                .iter()
                .map(|(a, b)| (a.text.to_string(), b.text.trim().to_lowercase()))
                .collect();
            plugboard::save(&self.root, &r.format, &r.device, &r.expected, rows)?;
            self.rules = None;
            self.message = "Saved the metadata rules for this library.".into();
        }
        Ok(())
    }
}
fn input(
    t: Theme,
    id: &str,
    label: &str,
    edit: &TextEdit,
    field: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    text_input(edit, type_::BODY)
        .key(id.to_owned())
        .label(label.to_owned())
        .single_line()
        .h(34.)
        .px(8.)
        .color(t.text)
        .fill(t.card)
        .border(1., t.card_border)
        .w_full()
        .on_edit(field)
}
pub fn view(e: &Editor, t: Theme) -> El {
    let mut pane = col()
        .fill(t.bg)
        .w_full()
        .gap(7.)
        .px(18.)
        .py(18.)
        .child(heading("Export settings", 24., t));
    if let Some(r) = &e.rules {
        pane = pane
            .child(heading(
                format!("Metadata rules for {} · {}", r.format, r.device),
                18.,
                t,
            ))
            .child(muted(
                format!("Destination fields: {}", plugboard::DESTINATIONS.join(", ")),
                t,
            ));
        for (i, (template, dest)) in r.rows.iter().enumerate() {
            pane = pane
                .child(muted("Source template", t))
                .child(input(
                    t,
                    &format!("rule-template-{i}"),
                    "Source template",
                    template,
                    move |s| {
                        &mut s
                            .export_editor
                            .as_mut()
                            .unwrap()
                            .rules
                            .as_mut()
                            .unwrap()
                            .rows[i]
                            .0
                    },
                ))
                .child(muted("Destination field", t))
                .child(input(
                    t,
                    &format!("rule-field-{i}"),
                    "Destination field",
                    dest,
                    move |s| {
                        &mut s
                            .export_editor
                            .as_mut()
                            .unwrap()
                            .rules
                            .as_mut()
                            .unwrap()
                            .rows[i]
                            .1
                    },
                ))
                .child(button(
                    &format!("remove-rule-{i}"),
                    "Remove rule",
                    t,
                    true,
                    move |s, _| {
                        s.export_editor
                            .as_mut()
                            .unwrap()
                            .rules
                            .as_mut()
                            .unwrap()
                            .rows
                            .remove(i);
                    },
                ));
        }
        pane = pane.child(
            row()
                .gap(6.)
                .child(button("add-rule", "Add rule", t, true, |s, _| {
                    s.export_editor
                        .as_mut()
                        .unwrap()
                        .rules
                        .as_mut()
                        .unwrap()
                        .rows
                        .push((TextEdit::new(""), TextEdit::new("title")))
                }))
                .child(button("save-rules", "Save rules", t, true, |s, _| {
                    let e = s.export_editor.as_mut().unwrap();
                    if let Err(err) = e.save_rules() {
                        e.message = err.to_string()
                    }
                }))
                .child(button("cancel-rules", "Cancel", t, true, |s, _| {
                    s.export_editor.as_mut().unwrap().rules = None
                })),
        );
    } else {
        for (i, label) in [
            "Filename template",
            "Formats (all or comma-separated)",
            "Date format",
        ]
        .iter()
        .enumerate()
        {
            pane = pane.child(muted(*label, t)).child(input(
                t,
                &format!("export-pref-{i}"),
                label,
                &e.fields[i],
                move |s| &mut s.export_editor.as_mut().unwrap().fields[i],
            ));
        }
        type Flag = fn(&mut Options) -> &mut bool;
        let flags: [(&str, bool, Flag); 7] = [
            ("Update embedded metadata", e.prefs.update, |p| {
                &mut p.update
            }),
            ("Save cover", e.prefs.cover, |p| &mut p.cover),
            ("Save metadata file", e.prefs.opf, |p| &mut p.opf),
            ("Save attachments", e.prefs.extra_files, |p| {
                &mut p.extra_files
            }),
            ("Convert filenames to ASCII", e.prefs.asciiize, |p| {
                &mut p.asciiize
            }),
            ("Use lowercase filenames", e.prefs.lowercase, |p| {
                &mut p.lowercase
            }),
            (
                "Replace spaces with underscores",
                e.prefs.underscores,
                |p| &mut p.underscores,
            ),
        ];
        for (i, (label, value, field)) in flags.into_iter().enumerate() {
            pane = pane.child(button(
                &format!("export-flag-{i}"),
                &format!("{label} · {}", if value { "On" } else { "Off" }),
                t,
                true,
                move |s, _| {
                    let v = field(&mut s.export_editor.as_mut().unwrap().prefs);
                    *v = !*v;
                },
            ));
        }
        pane=pane.child(row().gap(6.).child(button("save-export-prefs","Save export settings",t,true,|s,_|{
            let e=s.export_editor.as_mut().unwrap(); e.prefs.template=e.fields[0].text.to_string(); e.prefs.formats=e.fields[1].text.to_string();e.prefs.timefmt=e.fields[2].text.to_string();
            match e.prefs.save_desktop(){Ok(())=>e.message="Saved export settings.".into(),Err(err)=>e.message=err.to_string()}
        })).child(button("close-export-prefs","Close",t,true,|s,_|s.export_editor=None)))
        .child(heading("Metadata plugboards",18.,t)).child(muted("Set the fields written to exported books or reader copies. Enter a format such as epub or any format, and a destination such as save_to_disk, SMART_DEVICE_APP or any device.",t));
        for (i, label) in ["Format", "Destination"].iter().enumerate() {
            pane = pane.child(muted(*label, t)).child(input(
                t,
                &format!("rule-target-{i}"),
                label,
                &e.target[i],
                move |s| &mut s.export_editor.as_mut().unwrap().target[i],
            ));
        }
        pane = pane.child(button("edit-rules", "Edit rules", t, true, |s, _| {
            let e = s.export_editor.as_mut().unwrap();
            if let Err(err) = e.load_rules() {
                e.message = err.to_string()
            }
        }));
    }
    if !e.message.is_empty() {
        pane = pane.child(muted(&e.message, t));
    }
    pane.scroll(ScrollSpec {
        stick_bottom: false,
    })
    .w_full()
    .h_full()
}
