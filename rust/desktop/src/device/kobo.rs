pub(crate) mod epub;
use super::{Mounted, State, Update, dialog};
use crate::{
    theme::Palette,
    ui::{button, filled_button, text_field, tonal_button},
};
use bindery_devices::{
    folder::{self, Storage},
    kobo_shelves::{self, Action},
};
use rune::{El, TextEdit, Tx, col, row};

impl State {
    fn kobo_main_volume(&mut self, tx: &mut Tx, model: Mounted) {
        let Some(card) = self.devices.folder.clone() else {
            return;
        };
        tx.open_folder(
            dialog("Select your Kobo’s main drive (not the SD card)"),
            move |s: &mut State, answer, _| {
                if let Some(main) = s.picked(answer) {
                    if !main.join(".kobo/KoboReader.sqlite").is_file() {
                        s.set_error("Select your Kobo’s main drive (not the SD card).");
                        return;
                    }
                    let mut model = model;
                    model.profile.main_storage = Some(main);
                    s.read_mounted(card, Some(model));
                }
            },
        );
    }
    fn edit_kobo_shelf(&mut self, action: Action) {
        let (Some(root), Some(model), Some(book)) = (
            self.devices.folder.clone(),
            self.devices.model.clone(),
            self.devices
                .mounted_selected
                .and_then(|i| self.devices.books.get(i))
                .cloned(),
        ) else {
            return;
        };
        let name = self.devices.kobo_shelf.text.clone();
        self.run("Updating selected Kobo shelf…", move || {
            let n = kobo_shelves::edit(
                &root,
                &model.profile,
                model.storage,
                &book.path,
                &name,
                action,
            )
            .map_err(|e| e.to_string())?;
            let books = folder::mounted_books(&root, &model.profile, model.storage)
                .map_err(|e| e.to_string())?;
            let (msg, level) = shelf_edit_feedback(action, n, &book.title, &name);
            Ok(Update::Folder(root, books, Some(model), msg, level))
        })
    }
}

pub(crate) fn shelf_edit_feedback(
    action: Action,
    n: usize,
    title: &str,
    name: &str,
) -> (String, crate::theme::StatusLevel) {
    if matches!(action, Action::Remove) {
        if n == 0 {
            (
                "This book is not on that shelf.".into(),
                crate::theme::StatusLevel::Info,
            )
        } else {
            (
                format!("Removed “{title}” from “{name}”."),
                crate::theme::StatusLevel::Success,
            )
        }
    } else if n == 0 {
        (
            "No matching configured shelves for this book.".into(),
            crate::theme::StatusLevel::Info,
        )
    } else {
        (
            format!(
                "Updated {} for “{title}”.",
                crate::theme::plural(n, "shelf", "shelves"),
            ),
            crate::theme::StatusLevel::Success,
        )
    }
}

pub(crate) struct CoverEditor {
    legacy: bool,
    options: bindery_devices::kobo_covers::Preferences,
    color: TextEdit,
}

fn cover_settings(s: &State, p: Palette, legacy: bool) -> El {
    use bindery_devices::kobo_covers::Preferences;
    let Some(editor) = s.devices.kobo_cover.as_ref().filter(|e| e.legacy == legacy) else {
        return row().child(button(
            "kobo-cover-settings",
            "Cover settings",
            p,
            !s.busy,
            move |s, _| match Preferences::load(legacy) {
                Ok(options) => {
                    let color = TextEdit::new(&options.letterbox_fs_covers_color);
                    s.devices.kobo_cover = Some(CoverEditor {
                        legacy,
                        options,
                        color,
                    });
                }
                Err(e) => s.set_error(e.to_string()),
            },
        ));
    };
    let options = &editor.options;
    let toggle = |key: &str,
                  label: &str,
                  checked: bool,
                  active: bool,
                  field: fn(&mut Preferences) -> &mut bool| {
        crate::theme::switch_control(key, label, checked, p, !s.busy && active, move |s| {
            if let Some(e) = &mut s.devices.kobo_cover {
                let setting = field(&mut e.options);
                *setting = !*setting;
            }
        })
    };
    let mut controls = crate::theme::inset_panel(p)
        .key("kobo-cover-editor")
        .gap(8.)
        .child(
            row()
                .gap(14.)
                .flex_wrap()
                .child(toggle(
                    "kobo-cover-upload",
                    "Upload covers",
                    options.upload_covers,
                    true,
                    |o| &mut o.upload_covers,
                ))
                .child(toggle(
                    "kobo-cover-gray",
                    "Grayscale",
                    options.upload_grayscale,
                    options.upload_covers,
                    |o| &mut o.upload_grayscale,
                )),
        );
    if !legacy {
        controls = controls
            .child(
                row()
                    .gap(14.)
                    .flex_wrap()
                    .child(toggle(
                        "kobo-cover-aspect",
                        "Keep aspect ratio",
                        options.keep_cover_aspect,
                        options.upload_covers,
                        |o| &mut o.keep_cover_aspect,
                    ))
                    .child(toggle(
                        "kobo-cover-letterbox",
                        "Pad full-screen covers",
                        options.letterbox_fs_covers,
                        options.upload_covers && options.keep_cover_aspect,
                        |o| &mut o.letterbox_fs_covers,
                    )),
            )
            .child(
                row()
                    .gap(14.)
                    .flex_wrap()
                    .child(toggle(
                        "kobo-cover-dither",
                        "Optimize grayscale shading",
                        options.dithered_covers,
                        options.upload_covers && options.upload_grayscale,
                        |o| &mut o.dithered_covers,
                    ))
                    .child(toggle(
                        "kobo-cover-png",
                        "Save as PNG",
                        options.png_covers,
                        options.upload_covers,
                        |o| &mut o.png_covers,
                    )),
            );
        if options.letterbox_fs_covers && options.keep_cover_aspect && options.upload_covers {
            let hsv = rune_kit::Hsv::from_hex(&editor.color.text)
                .unwrap_or_else(|| rune_kit::Hsv::new(0.0, 0.0, 0.0));
            controls = controls.child(
                rune_kit::ColorPicker::new(hsv)
                    .label("Padding color")
                    .size(220., 110.)
                    .swatches([
                        rune_kit::Hsv::from_srgb8([0x00, 0x00, 0x00]),
                        rune_kit::Hsv::from_srgb8([0x22, 0x22, 0x22]),
                        rune_kit::Hsv::from_srgb8([0x80, 0x80, 0x80]),
                        rune_kit::Hsv::from_srgb8([0xe5, 0xe5, 0xe5]),
                        rune_kit::Hsv::from_srgb8([0xff, 0xff, 0xff]),
                    ])
                    .hex_field(&editor.color, |s: &mut State| {
                        if let Some(ed) = s.devices.kobo_cover.as_mut() {
                            &mut ed.color
                        } else {
                            &mut s.scratch_edit
                        }
                    })
                    .disabled(s.busy)
                    .on_change(|s: &mut State, hsv, _| {
                        if let Some(ed) = s.devices.kobo_cover.as_mut() {
                            rune_kit::ColorPicker::sync_hex(&mut ed.color, hsv);
                        }
                    })
                    .build(crate::theme::kit_ref(p))
                    .key("kobo-cover-letterbox-color"),
            );
        }
    }
    controls.child(
        row()
            .key("kobo-cover-actions")
            .gap(8.)
            .child(button(
                "kobo-cancel-covers",
                "Cancel",
                p,
                !s.busy,
                |s, _| s.devices.kobo_cover = None,
            ))
            .child(filled_button(
                "kobo-save-covers",
                "Save cover settings",
                p,
                !s.busy,
                move |s, _| {
                    let Some(options) = s.devices.kobo_cover.as_ref().map(|e| {
                        let mut opts = e.options.clone();
                        opts.letterbox_fs_covers_color = e.color.text.trim().to_string();
                        opts
                    }) else {
                        return;
                    };
                    s.run("Saving Kobo cover settings…", move || {
                        options.save(legacy).map_err(|e| e.to_string())?;
                        Ok(Update::KoboCoverSaved)
                    });
                },
            )),
    )
}

pub(super) fn view(s: &State, p: Palette) -> Option<El> {
    let model = s.devices.model.as_ref().filter(|m| m.profile.kobo())?;
    let mut panel =
        col()
            .key("kobo-panel")
            .gap(8.)
            .child(cover_settings(s, p, model.profile.config == "KOBO"));
    if model.profile.config == "KOBOTOUCH" {
        panel = panel
            .child(
                col()
                    .key("kobo-epub-section")
                    .child(epub::view(s, p, model)),
            )
            .child(col().key("kobo-visibility-section").child(visibility(s, p)));
    }
    if let Some(shelf) = shelves(s, p) {
        panel = panel.child(shelf);
    }
    Some(panel)
}

fn visibility(s: &State, p: Palette) -> El {
    use bindery_devices::kobo_catalogue::Visibility;
    let Some(options) = s.devices.kobo_visibility else {
        return row().child(button(
            "kobo-show-visibility",
            "Kobo store visibility",
            p,
            !s.busy,
            |s, _| match Visibility::load() {
                Ok(options) => s.devices.kobo_visibility = Some(options),
                Err(error) => s.set_error(error.to_string()),
            },
        ));
    };
    let mut panel = crate::theme::inset_panel(p)
        .key("kobo-visibility-editor")
        .gap(8.);
    for (key, label, enabled) in [
        ("archives", "Archived books", options.show_archived_books),
        ("previews", "Previews", options.show_previews),
        (
            "recommendations",
            "Recommendations",
            options.show_recommendations,
        ),
    ] {
        panel = panel.child(row().child(crate::theme::switch_control(
            key,
            label,
            enabled,
            p,
            !s.busy,
            move |s| {
                let Some(vis) = s.devices.kobo_visibility.as_mut() else {
                    return;
                };
                match key {
                    "archives" => vis.show_archived_books = !enabled,
                    "previews" => vis.show_previews = !enabled,
                    _ => vis.show_recommendations = !enabled,
                }
            },
        )));
    }
    panel.child(
        row()
            .gap(8.)
            .child(button(
                "kobo-cancel-visibility",
                "Cancel",
                p,
                !s.busy,
                |s, _| s.devices.kobo_visibility = None,
            ))
            .child(filled_button(
                "kobo-save-visibility",
                "Save settings",
                p,
                !s.busy,
                |s, _| {
                    let Some(vis) = s.devices.kobo_visibility else {
                        return;
                    };
                    s.run("Saving Kobo store visibility settings…", move || {
                        vis.save().map_err(|e| e.to_string())?;
                        Ok(Update::KoboVisibilitySaved)
                    });
                },
            )),
    )
}

fn shelves(s: &State, p: Palette) -> Option<El> {
    let d = &s.devices;
    let model = d.model.as_ref().filter(|m| m.profile.kobo())?;
    if model.storage == Storage::CardA && model.profile.main_storage.is_none() {
        let model = model.clone();
        return Some(row().child(tonal_button(
            "kobo-main-storage",
            "Connect main Kobo drive…",
            p,
            !s.busy,
            move |s, tx| s.kobo_main_volume(tx, model.clone()),
        )));
    }
    let book = d.mounted_selected.and_then(|i| d.books.get(i))?;
    if book
        .kobo
        .as_ref()
        .is_some_and(|k| !k.sideloaded || !k.allows_shelves)
        || book.path.starts_with('.')
        || book.path.starts_with("koboExtStorage/")
    {
        return None;
    }
    let kit = crate::theme::kit_ref(p);
    let input = rune_kit::Field::new()
        .label("Kobo shelf")
        .control(text_field(
            &d.kobo_shelf,
            "kobo-shelf-name",
            "Kobo shelf",
            "Shelf name…",
            p,
            !s.busy,
            |s: &mut State| &mut s.devices.kobo_shelf,
        ))
        .build(kit)
        .grow(1.)
        .min_w(160.);
    let ready = !s.busy && !d.kobo_shelf.text.trim().is_empty();
    Some(
        col()
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .items_end()
                    .flex_wrap()
                    .child(input)
                    .child(
                        row()
                            .gap(8.)
                            .child(tonal_button(
                                "kobo-add-shelf",
                                "Add to shelf",
                                p,
                                ready,
                                |s, _| s.edit_kobo_shelf(Action::Add),
                            ))
                            .child(button(
                                "kobo-create-shelf",
                                "Create & add",
                                p,
                                ready,
                                |s, _| s.edit_kobo_shelf(Action::CreateAndAdd),
                            )),
                    ),
            )
            .child(
                row()
                    .gap(8.)
                    .flex_wrap()
                    .child(button(
                        "kobo-remove-shelf",
                        "Remove from shelf",
                        p,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Remove),
                    ))
                    .child(button(
                        "kobo-configured-shelves",
                        "Sync shelves from library",
                        p,
                        !s.busy,
                        |s, _| s.edit_kobo_shelf(Action::Configured),
                    )),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use std::{env, fs, process::Command};

    fn drain(rt: &mut Runtime<State>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut tx = crate::Tx::default();
        while rt.state.busy && std::time::Instant::now() < deadline {
            if rt.state.poll_job(&mut tx) {
                rt.invalidate();
                rt.frame(1. / 60.);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!rt.state.busy, "Kobo save job timed out");
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        for _ in 0..30 {
            rt.frame(1. / 60.);
        }
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing Kobo control {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
    }

    #[test]
    fn rune_saves_kobo_cover_preferences_for_both_drivers() {
        // Scope Bindery's configuration directory to this fixture process.
        const CHILD: &str = "RUNE_KOBO_COVER_EDITOR_TEST";
        if env::var_os(CHILD).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "device::kobo::tests::rune_saves_kobo_cover_preferences_for_both_drivers",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cfg = std::path::PathBuf::from(env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
        for legacy in [true, false] {
            let name = if legacy { "KOBO" } else { "KOBOTOUCH" };
            let path = cfg.join(format!("device_drivers_{name}.py.json"));
            fs::write(&path, br#"{"save_template":"Books/{title}"}"#).unwrap();
            let mut state = State::default();
            let profile = bindery_devices::drivers()
                .into_iter()
                .filter_map(|d| d.profile)
                .find(|p| p.config == name)
                .unwrap();
            state.devices.model = Some(Mounted {
                name: name.into(),
                profile: Box::new(profile),
                storage: Storage::Main,
            });
            let mut rt = Runtime::new(
                state,
                |s, cx| view(s, crate::theme::palette(cx.system_dark())).unwrap(),
                (1000., 660.),
                Env {
                    system_dark: false,
                    scale: 1.,
                },
            );
            click(&mut rt, "kobo-cover-settings");
            click(&mut rt, "kobo-cover-upload");
            if !legacy {
                for key in [
                    "kobo-cover-gray",
                    "kobo-cover-aspect",
                    "kobo-cover-letterbox",
                    "kobo-cover-dither",
                    "kobo-cover-png",
                ] {
                    click(&mut rt, key);
                }
                rt.state.devices.kobo_cover.as_mut().unwrap().color = TextEdit::new("#123abc");
                rt.invalidate();
            }
            click(&mut rt, "kobo-save-covers");
            drain(&mut rt);
            assert!(rt.state.devices.kobo_cover.is_none());
            let v: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(v["save_template"], "Books/{title}");
            if legacy {
                assert_eq!(v["extra_customization"][1], false);
            } else {
                for key in [
                    "upload_covers",
                    "upload_grayscale",
                    "keep_cover_aspect",
                    "letterbox_fs_covers",
                    "dithered_covers",
                    "png_covers",
                ] {
                    assert_eq!(v[key], true, "{key}");
                }
                assert_eq!(v["letterbox_fs_covers_color"], "#123abc");
                // Seed existing format_map & override_kobo_replace_existing to verify Kobo EPUB
                // settings preserve them untouched while Transfer settings owns format priority.
                let mut seeded: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                seeded.insert(
                    "format_map".into(),
                    serde_json::json!(["epub", "kepub", "pdf"]),
                );
                seeded.insert("override_kobo_replace_existing".into(), false.into());
                fs::write(&path, serde_json::to_vec(&seeded).unwrap()).unwrap();
                click(&mut rt, "kobo-epub-settings");
                drain(&mut rt);
                click(&mut rt, "kobo-affect-hyphenation");
                click(&mut rt, "kobo-hyphen-word");
                rt.key(rune::KeyEvent {
                    key: rune::Key::Command('a'),
                    mods: rune::Mods {
                        cmd: true,
                        ..Default::default()
                    },
                });
                rt.paste("9".to_string());
                click(&mut rt, "kobo-save-epub-settings");
                drain(&mut rt);
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(saved["hyphenation_min_chars"], 9);
                assert_eq!(saved["affect_hyphenation"], true);
                click(&mut rt, "kobo-epub-settings");
                drain(&mut rt);
                click(&mut rt, "kobo-kepubify");
                click(&mut rt, "kobo-modify-css");
                click(&mut rt, "kobo-save-epub-settings");
                drain(&mut rt);
                assert!(rt.state.devices.kobo_epub.is_none());
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(
                    saved["format_map"],
                    serde_json::json!(["epub", "kepub", "pdf"])
                );
                assert_eq!(saved["kepubify"], false);
                assert_eq!(saved["modify_css"], true);
                assert_eq!(saved["override_kobo_replace_existing"], false);
                assert_eq!(saved["save_template"], "Books/{title}");
                assert_eq!(saved["letterbox_fs_covers_color"], "#123abc");
            }
        }
    }

    #[test]
    fn kobo_png_covers_toggle_decoupled_from_grayscale() {
        const CHILD: &str = "RUNE_KOBO_PNG_DECOUPLED_TEST";
        if env::var_os(CHILD).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "device::kobo::tests::kobo_png_covers_toggle_decoupled_from_grayscale",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let cfg = std::path::PathBuf::from(env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
        let path = cfg.join("device_drivers_KOBOTOUCH.py.json");
        fs::write(
            &path,
            br#"{"upload_covers":true,"upload_grayscale":false,"png_covers":false}"#,
        )
        .unwrap();
        let mut state = State::default();
        let profile = bindery_devices::drivers()
            .into_iter()
            .filter_map(|d| d.profile)
            .find(|p| p.config == "KOBOTOUCH")
            .unwrap();
        state.devices.model = Some(Mounted {
            name: "KOBOTOUCH".into(),
            profile: Box::new(profile),
            storage: Storage::Main,
        });
        let mut rt = Runtime::new(
            state,
            |s, cx| view(s, crate::theme::palette(cx.system_dark())).unwrap(),
            (1000., 660.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "kobo-cover-settings");
        click(&mut rt, "kobo-cover-png");
        click(&mut rt, "kobo-save-covers");
        drain(&mut rt);
        let v: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(v["upload_covers"], true);
        assert_eq!(v["upload_grayscale"], false);
        assert_eq!(v["png_covers"], true);
    }
}
