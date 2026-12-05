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
pub(super) fn view(s: &State, t: Theme, model: &Mounted) -> El {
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
            t,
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
            button(
                key,
                &format!("{label} {}", if on { "on" } else { "off" }),
                t,
                !s.busy && active,
                move |s, _| {
                    if let Some(e) = &mut s.devices.kobo_epub {
                        let v = field(&mut e.options);
                        *v = !*v;
                    }
                },
            )
        };
    let mut controls = col().gap(6.).child(
        row()
            .gap(5.)
            .child(toggle(
                "kobo-kepubify",
                "Convert EPUB to KEPUB",
                opts.kepubify,
                true,
                |p| &mut p.kepubify,
            ))
            .child(toggle(
                "kobo-update-size",
                "Update size when replacing a book",
                opts.override_kobo_replace_existing,
                true,
                |p| &mut p.override_kobo_replace_existing,
            )),
    );
    controls = controls.child(
        row()
            .gap(6.)
            .center_y()
            .child(muted("Send formats, in order", t))
            .child(
                text_input(&e.formats, type_::BODY)
                    .key("kobo-format-order")
                    .label("Send formats, in order")
                    .single_line()
                    .w(330.)
                    .h(32.)
                    .px(8.)
                    .radius(4.)
                    .color(t.text)
                    .fill(t.card)
                    .border(1., t.card_border)
                    .on_edit(|s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().formats),
            ),
    );
    if opts.kepubify {
        controls = controls.child(
            text_input(&e.condition, type_::BODY)
                .key("kobo-convert-condition")
                .label("Conversion template (empty converts all)")
                .single_line()
                .w_full()
                .h(32.)
                .px(8.)
                .radius(4.)
                .color(t.text)
                .fill(t.card)
                .border(1., t.card_border)
                .on_edit(|s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().condition),
        );
        controls = controls.child(
            row()
                .gap(5.)
                .child(toggle(
                    "kobo-set-hyphenation",
                    "Set hyphenation",
                    opts.affect_hyphenation,
                    true,
                    |p| &mut p.affect_hyphenation,
                ))
                .child(toggle(
                    "kobo-disable-hyphenation",
                    "Disable hyphenation",
                    opts.disable_hyphenation,
                    opts.affect_hyphenation,
                    |p| &mut p.disable_hyphenation,
                )),
        );
        if opts.affect_hyphenation && !opts.disable_hyphenation {
            let mut fields = row().gap(5.);
            for (i, label) in [
                "Word length",
                "Before break",
                "After break",
                "Consecutive lines",
            ]
            .iter()
            .enumerate()
            {
                fields = fields.child(
                    text_input(&e.limits[i], type_::BODY)
                        .key(format!("kobo-hyphen-{i}"))
                        .label(*label)
                        .single_line()
                        .w(140.)
                        .h(32.)
                        .px(8.)
                        .radius(4.)
                        .color(t.text)
                        .fill(t.card)
                        .border(1., t.card_border)
                        .on_edit(move |s: &mut State| {
                            &mut s.devices.kobo_epub.as_mut().unwrap().limits[i]
                        }),
                );
            }
            controls = controls.child(fields);
        }
    }
    controls = controls.child(toggle(
        "kobo-modify-css",
        "Use reader stylesheets",
        opts.modify_css,
        true,
        |p| &mut p.modify_css,
    ));
    if opts.modify_css {
        controls = controls
            .child(
                text_input(&e.css, type_::BODY)
                    .key("kobo-css-all")
                    .label("Stylesheet for all Kobo readers")
                    .w_full()
                    .h(60.)
                    .px(8.)
                    .radius(4.)
                    .color(t.text)
                    .fill(t.card)
                    .border(1., t.card_border)
                    .on_edit(|s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().css),
            )
            .child(
                text_input(&e.device_css, type_::BODY)
                    .key("kobo-css-device")
                    .label("Stylesheet for this model")
                    .w_full()
                    .h(60.)
                    .px(8.)
                    .radius(4.)
                    .color(t.text)
                    .fill(t.card)
                    .border(1., t.card_border)
                    .on_edit(|s: &mut State| &mut s.devices.kobo_epub.as_mut().unwrap().device_css),
            );
    }
    controls.child(
        row()
            .gap(6.)
            .child(button(
                "kobo-save-epub-settings",
                "Save transfer settings",
                t,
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
                t,
                !s.busy,
                |s, _| s.devices.kobo_epub = None,
            )),
    )
}
