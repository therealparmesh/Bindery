//! KoboTouch preferences used while sending EPUBs.
use super::*;
use bindery_devices::kobo_send::Settings;
pub(crate) struct Editor {
    options: Settings,
    condition: TextEdit,
    formats: TextEdit,
    css: TextEdit,
    device_css: TextEdit,
    pid: u16,
}
impl Editor {
    fn load(pid: u16, defaults: &[String]) -> Result<Self, String> {
        let options = Settings::load().map_err(|e| e.to_string())?;
        let map: serde_json::Value = serde_json::from_str(if options.per_device_css.is_empty() {
            "{}"
        } else {
            &options.per_device_css
        })
        .map_err(|e| e.to_string())?;
        let edit = |key: &str| TextEdit::new(map[key].as_str().unwrap_or(""));
        Ok(Self {
            condition: TextEdit::new(&options.template_for_kepubify),
            formats: TextEdit::new(options.format_map.as_deref().unwrap_or(defaults).join(", ")),
            css: edit("pid=-1"),
            device_css: edit(&format!("pid={pid}")),
            pid,
            options,
        })
    }
    fn prepared(&self) -> Result<Settings, String> {
        let mut options = self.options.clone();
        let mut formats = Vec::new();
        for token in self
            .formats
            .text
            .split([',', ' '])
            .filter(|s| !s.is_empty())
        {
            let fmt = token.trim().to_ascii_lowercase();
            if fmt.is_empty() || !fmt.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err("Enter book format extensions separated by commas.".into());
            }
            if !formats.contains(&fmt) {
                formats.push(fmt);
            }
        }
        if formats.is_empty() {
            return Err("Choose at least one book format.".into());
        }
        options.format_map = Some(formats);
        options.template_for_kepubify = self.condition.text.clone();
        let mut map: std::collections::BTreeMap<String, String> =
            serde_json::from_str(if options.per_device_css.is_empty() {
                "{}"
            } else {
                &options.per_device_css
            })
            .map_err(|e| e.to_string())?;
        for (key, value) in [
            ("pid=-1".into(), &self.css.text),
            (format!("pid={}", self.pid), &self.device_css.text),
        ] {
            if value.trim().is_empty() {
                map.remove(&key);
            } else {
                map.insert(key, value.clone());
            }
        }
        options.per_device_css = serde_json::to_string(&map).map_err(|e| e.to_string())?;
        Ok(options)
    }
}
pub(super) fn view(s: &State, p: Palette, model: &Mounted) -> El {
    let Some(e) = s.devices.kobo_epub.as_ref() else {
        let product = model.profile.usb_product;
        let formats = model.profile.formats.clone();
        let main = if model.storage == Storage::Main {
            s.devices.folder.clone()
        } else {
            model.profile.main_storage.clone()
        };
        return button(
            "kobo-epub-settings",
            "EPUB transfer settings",
            p,
            !s.busy,
            move |s, _| {
                let main = main.clone();
                let formats = formats.clone();
                s.run("Loading Kobo EPUB settings…", move || {
                    let pid =
                        bindery_devices::kobo_send::effective_product(product, main.as_deref());
                    let editor = Editor::load(pid, &formats)?;
                    Ok(Update::KoboEpubLoaded(Box::new(editor)))
                });
            },
        );
    };
    let opts = &e.options;
    let toggle =
        |key: &str, label: &str, on: bool, active: bool, field: fn(&mut Settings) -> &mut bool| {
            crate::theme::switch_control(key, label, on, p, !s.busy && active, move |s| {
                if let Some(e) = &mut s.devices.kobo_epub {
                    let v = field(&mut e.options);
                    *v = !*v;
                }
            })
        };
    let mut controls = col().key("kobo-epub-editor").gap(6.).child(
        row()
            .gap(6.)
            .flex_wrap()
            .child(toggle(
                "kobo-kepubify",
                "Convert EPUB to KEPUB",
                opts.kepubify,
                true,
                |o| &mut o.kepubify,
            ))
            .child(toggle(
                "kobo-update-size",
                "Update size when replacing",
                opts.override_kobo_replace_existing,
                true,
                |o| &mut o.override_kobo_replace_existing,
            )),
    );
    let kit = crate::theme::kit_ref(p);
    controls = controls.child(
        rune_kit::Field::new()
            .label("Send formats, in priority order")
            .control(
                text_field(
                    &e.formats,
                    "kobo-format-order",
                    "Send formats, in order",
                    "kepub, epub, pdf",
                    p,
                    !s.busy,
                    |s: &mut State| {
                        if let Some(ed) = s.devices.kobo_epub.as_mut() {
                            &mut ed.formats
                        } else {
                            &mut s.scratch_edit
                        }
                    },
                )
                .w(340.),
            )
            .build(kit),
    );
    if opts.kepubify {
        controls = controls.child(
            rune_kit::Field::new()
                .label("Conversion template (leave empty to convert all)")
                .control(text_field(
                    &e.condition,
                    "kobo-convert-condition",
                    "Conversion template (empty converts all)",
                    "",
                    p,
                    !s.busy,
                    |s: &mut State| {
                        if let Some(ed) = s.devices.kobo_epub.as_mut() {
                            &mut ed.condition
                        } else {
                            &mut s.scratch_edit
                        }
                    },
                ))
                .build(kit)
                .key("kobo-kepubify-options"),
        );
    }
    controls = controls.child(toggle(
        "kobo-modify-css",
        "Use reader stylesheets",
        opts.modify_css,
        true,
        |o| &mut o.modify_css,
    ));
    if opts.modify_css {
        controls = controls.child(
            col()
                .key("kobo-css-options")
                .w_full()
                .gap(8.)
                .child(
                    rune_kit::Field::new()
                        .label("Stylesheet for all Kobo readers")
                        .control(crate::ui::multiline_field(
                            &e.css,
                            "kobo-css-all",
                            "Stylesheet for all Kobo readers",
                            p,
                            !s.busy,
                            |s: &mut State| {
                                if let Some(ed) = s.devices.kobo_epub.as_mut() {
                                    &mut ed.css
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        ))
                        .build(kit),
                )
                .child(
                    rune_kit::Field::new()
                        .label("Stylesheet for this model")
                        .control(crate::ui::multiline_field(
                            &e.device_css,
                            "kobo-css-device",
                            "Stylesheet for this model",
                            p,
                            !s.busy,
                            |s: &mut State| {
                                if let Some(ed) = s.devices.kobo_epub.as_mut() {
                                    &mut ed.device_css
                                } else {
                                    &mut s.scratch_edit
                                }
                            },
                        ))
                        .build(kit),
                ),
        );
    }
    controls.child(
        row()
            .key("kobo-epub-actions")
            .gap(6.)
            .child(filled_button(
                "kobo-save-epub-settings",
                "Save transfer settings",
                p,
                !s.busy,
                |s, _| {
                    let Some(ed) = s.devices.kobo_epub.as_ref() else {
                        return;
                    };
                    match ed.prepared() {
                        Ok(options) => {
                            s.run("Saving Kobo EPUB settings…", move || {
                                options.save().map_err(|e| e.to_string())?;
                                Ok(Update::KoboEpubSaved)
                            });
                        }
                        Err(msg) => s.set_error(msg),
                    }
                },
            ))
            .child(button(
                "kobo-cancel-epub-settings",
                "Cancel",
                p,
                !s.busy,
                |s, _| s.devices.kobo_epub = None,
            )),
    )
}
