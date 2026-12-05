//! KoboTouch preferences used while sending EPUBs.
use super::*;
use calibre_devices::kobo_send::Settings;
pub(in crate::device) struct Editor {
    options: Settings,
    condition: TextEdit,
    formats: TextEdit,
    limits: [TextEdit; 4],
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
            limits: [
                options.hyphenation_min_chars,
                options.hyphenation_min_chars_before,
                options.hyphenation_min_chars_after,
                options.hyphenation_limit_lines,
            ]
            .map(|n| TextEdit::new(n.to_string())),
            css: edit("pid=-1"),
            device_css: edit(&format!("pid={pid}")),
            pid,
            options,
        })
    }
    fn save(&mut self) -> Result<(), String> {
        let mut n = [0; 4];
        for (i, text) in self.limits.iter().enumerate() {
            let min = if i == 1 || i == 2 { 2 } else { 0 };
            n[i] = text
                .text
                .trim()
                .parse::<i32>()
                .ok()
                .filter(|v| (min..=20).contains(v))
                .ok_or_else(|| format!("Enter a hyphenation limit between {min} and 20"))?;
        }
        [
            self.options.hyphenation_min_chars,
            self.options.hyphenation_min_chars_before,
            self.options.hyphenation_min_chars_after,
            self.options.hyphenation_limit_lines,
        ] = n;
        let mut formats = Vec::new();
        for token in self
            .formats
            .text
            .split([',', ' '])
            .filter(|s| !s.is_empty())
        {
            let fmt = token.trim().to_ascii_lowercase();
            if fmt.is_empty() || !fmt.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err("Enter book format extensions separated by commas".into());
            }
            if !formats.contains(&fmt) {
                formats.push(fmt);
            }
        }
        if formats.is_empty() {
            return Err("Choose at least one book format".into());
        }
        self.options.format_map = Some(formats);
        self.options.template_for_kepubify = self.condition.text.clone();
        let mut map: std::collections::BTreeMap<String, String> =
            serde_json::from_str(if self.options.per_device_css.is_empty() {
                "{}"
            } else {
                &self.options.per_device_css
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
        self.options.per_device_css = serde_json::to_string(&map).map_err(|e| e.to_string())?;
        self.options.save().map_err(|e| e.to_string())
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
                let pid = calibre_devices::kobo_send::effective_product(product, main.as_deref());
                match Editor::load(pid, &formats) {
                    Ok(editor) => s.devices.kobo_epub = Some(editor),
                    Err(err) => s.message = err,
                }
            },
        );
    };
    let opts = &e.options;
    let toggle =
        |key: &str, label: &str, on: bool, active: bool, field: fn(&mut Settings) -> &mut bool| {
            chip_button(
                key,
                &format!("{label}: {}", if on { "On" } else { "Off" }),
                on,
                p,
                !s.busy && active,
                move |s, _| {
                    if let Some(e) = &mut s.devices.kobo_epub {
                        let v = field(&mut e.options);
                        *v = !*v;
                    }
                },
            )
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
    controls = controls
        .child(field_label("Send formats, in priority order", p))
        .child(
            text_field(
                &e.formats,
                "kobo-format-order",
                "Send formats, in order",
                "kepub, epub, pdf",
                p,
                !s.busy,
                |s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().formats,
            )
            .w(340.),
        );
    if opts.kepubify {
        let mut kepub_box = col()
            .key("kobo-kepubify-options")
            .gap(6.)
            .child(field_label(
                "Conversion template (leave empty to convert all)",
                p,
            ))
            .child(text_field(
                &e.condition,
                "kobo-convert-condition",
                "Conversion template (empty converts all)",
                "",
                p,
                !s.busy,
                |s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().condition,
            ))
            .child(
                row()
                    .gap(6.)
                    .flex_wrap()
                    .child(toggle(
                        "kobo-set-hyphenation",
                        "Set hyphenation",
                        opts.affect_hyphenation,
                        true,
                        |o| &mut o.affect_hyphenation,
                    ))
                    .child(toggle(
                        "kobo-disable-hyphenation",
                        "Disable hyphenation",
                        opts.disable_hyphenation,
                        opts.affect_hyphenation,
                        |o| &mut o.disable_hyphenation,
                    )),
            );
        if opts.affect_hyphenation && !opts.disable_hyphenation {
            let mut fields = row().key("kobo-hyphen-fields").gap(6.).flex_wrap();
            for (i, label) in [
                "Word length",
                "Before break",
                "After break",
                "Consecutive lines",
            ]
            .iter()
            .enumerate()
            {
                fields = fields.child(col().gap(3.).w(140.).child(field_label(label, p)).child(
                    text_field(
                        &e.limits[i],
                        format!("kobo-hyphen-{i}"),
                        *label,
                        "",
                        p,
                        !s.busy,
                        move |s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().limits[i],
                    ),
                ));
            }
            kepub_box = kepub_box.child(fields);
        }
        controls = controls.child(kepub_box);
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
                .gap(6.)
                .child(field_label("Stylesheet for all Kobo readers", p))
                .child(crate::ui::multiline_field(
                    &e.css,
                    "kobo-css-all",
                    "Stylesheet for all Kobo readers",
                    p,
                    !s.busy,
                    |s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().css,
                ))
                .child(field_label("Stylesheet for this model", p))
                .child(crate::ui::multiline_field(
                    &e.device_css,
                    "kobo-css-device",
                    "Stylesheet for this model",
                    p,
                    !s.busy,
                    |s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().device_css,
                )),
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
                    if let Some(e) = &mut s.devices.kobo_epub {
                        match e.save() {
                            Ok(()) => {
                                s.devices.kobo_epub = None;
                                s.message = "Kobo EPUB settings saved".into();
                            }
                            Err(msg) => s.message = msg,
                        }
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
