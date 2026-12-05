pub(super) mod epub;
use super::{Mounted, State, Update, dialog};
use crate::ui::{button, muted};
use calibre_devices::{
    folder::{self, Storage},
    kobo_shelves::{self, Action},
};
use rune::{
    El, TextEdit, Tx, col, row, text_input,
    tok::{Theme, type_},
};

impl State {
    fn kobo_main_volume(&mut self, tx: &mut Tx, model: Mounted) {
        let Some(card) = self.devices.folder.clone() else {
            return;
        };
        tx.open_folder(
            dialog("Select the Kobo main storage containing .kobo/KoboReader.sqlite"),
            move |s: &mut State, answer, _| {
                if let Some(main) = s.picked(answer) {
                    if !main.join(".kobo/KoboReader.sqlite").is_file() {
                        s.message = "Select the main Kobo reader storage".into();
                        return;
                    }
                    let mut model = model.clone();
                    model.profile.main_storage = Some(main);
                    s.read_mounted(card.clone(), Some(model));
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
            let msg = if matches!(action, Action::Remove) {
                if n == 0 {
                    "The book was already off this shelf".into()
                } else {
                    format!("Removed {} from {}", book.title, name)
                }
            } else if n == 0 {
                "No matching configured shelves for this book".into()
            } else {
                format!("{} is on {n} selected shelf or shelves", book.title)
            };
            Ok(Update::Folder(root, books, Some(model), msg))
        })
    }
}

pub(super) struct CoverEditor {
    legacy: bool,
    options: calibre_devices::kobo_covers::Preferences,
    color: TextEdit,
}

fn cover_settings(s: &State, t: Theme, legacy: bool) -> El {
    use calibre_devices::kobo_covers::Preferences;
    let Some(editor) = s.devices.kobo_cover.as_ref().filter(|e| e.legacy == legacy) else {
        return button(
            "kobo-cover-settings",
            "Cover settings",
            t,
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
                Err(e) => s.message = e.to_string(),
            },
        );
    };
    let options = &editor.options;
    let toggle = |key: &str,
                  label: &str,
                  checked: bool,
                  active: bool,
                  field: fn(&mut Preferences) -> &mut bool| {
        button(
            key,
            &format!("{label} {}", if checked { "on" } else { "off" }),
            t,
            !s.busy && active,
            move |s, _| {
                if let Some(e) = &mut s.devices.kobo_cover {
                    let setting = field(&mut e.options);
                    *setting = !*setting;
                }
            },
        )
    };
    let mut controls = col().gap(5.).child(
        row()
            .gap(6.)
            .child(toggle(
                "kobo-cover-upload",
                "Upload covers",
                options.upload_covers,
                true,
                |p| &mut p.upload_covers,
            ))
            .child(toggle(
                "kobo-cover-gray",
                "Grayscale",
                options.upload_grayscale,
                options.upload_covers,
                |p| &mut p.upload_grayscale,
            )),
    );
    if !legacy {
        controls = controls
            .child(
                row()
                    .gap(6.)
                    .child(toggle(
                        "kobo-cover-aspect",
                        "Keep aspect ratio",
                        options.keep_cover_aspect,
                        options.upload_covers,
                        |p| &mut p.keep_cover_aspect,
                    ))
                    .child(toggle(
                        "kobo-cover-letterbox",
                        "Letterbox full covers",
                        options.letterbox_fs_covers,
                        options.upload_covers && options.keep_cover_aspect,
                        |p| &mut p.letterbox_fs_covers,
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .child(toggle(
                        "kobo-cover-dither",
                        "16-shade dither",
                        options.dithered_covers,
                        options.upload_covers && options.upload_grayscale,
                        |p| &mut p.dithered_covers,
                    ))
                    .child(toggle(
                        "kobo-cover-png",
                        "Save as PNG",
                        options.png_covers,
                        options.upload_covers && options.upload_grayscale,
                        |p| &mut p.png_covers,
                    )),
            );
        if options.letterbox_fs_covers && options.keep_cover_aspect && options.upload_covers {
            controls = controls.child(
                text_input(&editor.color, type_::BODY)
                    .key("kobo-cover-background")
                    .label("Letterbox color (#RRGGBB)")
                    .single_line()
                    .w(220.)
                    .h(32.)
                    .px(8.)
                    .radius(4.)
                    .color(t.text)
                    .fill(t.card)
                    .border(1., t.card_border)
                    .on_edit(|s: &mut State| &mut s.devices.kobo_cover.as_mut().unwrap().color),
            );
        }
    }
    controls.child(
        row()
            .gap(6.)
            .child(button(
                "kobo-save-covers",
                "Save cover settings",
                t,
                !s.busy,
                move |s, _| {
                    if let Some(e) = &mut s.devices.kobo_cover {
                        e.options.letterbox_fs_covers_color = e.color.text.trim().to_string();
                        match e.options.save(legacy) {
                            Ok(()) => {
                                s.message = "Kobo cover settings saved".into();
                                s.devices.kobo_cover = None;
                            }
                            Err(err) => s.message = err.to_string(),
                        }
                    }
                },
            ))
            .child(button(
                "kobo-cancel-covers",
                "Cancel",
                t,
                !s.busy,
                |s, _| s.devices.kobo_cover = None,
            )),
    )
}

pub(super) fn view(s: &State, t: Theme) -> Option<El> {
    let model = s.devices.model.as_ref().filter(|m| m.profile.kobo())?;
    let mut panel = col()
        .gap(5.)
        .child(cover_settings(s, t, model.profile.config == "KOBO"));
    if model.profile.config == "KOBOTOUCH" {
        panel = panel.child(epub::view(s, t, model)).child(visibility(s, t));
    }
    if let Some(shelf) = shelves(s, t) {
        panel = panel.child(shelf);
    }
    Some(panel)
}

fn visibility(s: &State, t: Theme) -> El {
    use calibre_devices::kobo_catalogue::Visibility;
    let Some(options) = s.devices.kobo_visibility else {
        return button(
            "kobo-show-visibility",
            "Store catalogue settings",
            t,
            !s.busy,
            |s, _| match Visibility::load() {
                Ok(options) => s.devices.kobo_visibility = Some(options),
                Err(error) => s.message = error.to_string(),
            },
        );
    };
    let mut panel = row().gap(5.);
    for (key, label, enabled) in [
        ("archives", "Archived books", options.show_archived_books),
        ("previews", "Previews", options.show_previews),
        (
            "recommendations",
            "Recommendations",
            options.show_recommendations,
        ),
    ] {
        panel = panel.child(button(
            key,
            &format!("{label} {}", if enabled { "on" } else { "off" }),
            t,
            !s.busy,
            move |s, _| {
                let Some(p) = s.devices.kobo_visibility.as_mut() else {
                    return;
                };
                match key {
                    "archives" => p.show_archived_books = !enabled,
                    "previews" => p.show_previews = !enabled,
                    _ => p.show_recommendations = !enabled,
                };
            },
        ));
    }
    panel.child(button(
        "kobo-save-visibility",
        "Apply catalogue settings",
        t,
        !s.busy,
        |s, _| {
            if let Some(p) = s.devices.kobo_visibility
                && let Err(e) = p.save()
            {
                s.message = e.to_string();
                return;
            }
            s.devices.kobo_visibility = None;
            if let Some(path) = s.devices.folder.clone() {
                s.read_mounted(path, s.devices.model.clone());
            }
        },
    ))
}

fn shelves(s: &State, t: Theme) -> Option<El> {
    let d = &s.devices;
    let model = d.model.as_ref().filter(|m| m.profile.kobo())?;
    if model.storage == Storage::CardA && model.profile.main_storage.is_none() {
        let model = model.clone();
        return Some(button(
            "kobo-main-storage",
            "Connect main storage for SD card covers and shelves",
            t,
            !s.busy,
            move |s, tx| s.kobo_main_volume(tx, model.clone()),
        ));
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
    let input = text_input(&d.kobo_shelf, type_::BODY)
        .key("kobo-shelf-name")
        .label("Shelf name")
        .single_line()
        .w(200.)
        .h(32.)
        .px(7.)
        .fill(t.card)
        .color(t.text)
        .on_edit(|s: &mut State| &mut s.devices.kobo_shelf);
    let ready = !s.busy && !d.kobo_shelf.text.trim().is_empty();
    Some(
        col()
            .gap(5.)
            .child(
                row()
                    .gap(6.)
                    .center_y()
                    .child(muted("Kobo shelf", t))
                    .child(input)
                    .child(button(
                        "kobo-add-shelf",
                        "Add to shelf",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Add),
                    ))
                    .child(button(
                        "kobo-create-shelf",
                        "Create and add",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::CreateAndAdd),
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .child(button(
                        "kobo-remove-shelf",
                        "Remove from this shelf",
                        t,
                        ready,
                        |s, _| s.edit_kobo_shelf(Action::Remove),
                    ))
                    .child(button(
                        "kobo-configured-shelves",
                        "Apply configured shelves",
                        t,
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

    #[test]
    fn rune_saves_kobo_cover_preferences_for_both_drivers() {
        // Scope calibre's actual configuration directory to this fixture process.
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
                .env("CALIBRE_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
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
        let cfg = std::path::PathBuf::from(env::var_os("CALIBRE_CONFIG_DIRECTORY").unwrap());
        for legacy in [true, false] {
            let name = if legacy { "KOBO" } else { "KOBOTOUCH" };
            let path = cfg.join(format!("device_drivers_{name}.py.json"));
            fs::write(&path, br#"{"save_template":"Books/{title}"}"#).unwrap();
            let mut state = State::default();
            let profile = calibre_devices::drivers()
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
                |s, cx| view(s, rune::tok::theme(cx.system_dark())).unwrap(),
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
                click(&mut rt, "kobo-epub-settings");
                click(&mut rt, "kobo-format-order");
                rt.key(rune::KeyEvent {
                    key: rune::Key::Command('a'),
                    mods: rune::Mods {
                        cmd: true,
                        ..Default::default()
                    },
                });
                rt.paste("epub, kepub, pdf".to_string());
                click(&mut rt, "kobo-set-hyphenation");
                click(&mut rt, "kobo-disable-hyphenation");
                click(&mut rt, "kobo-modify-css");
                click(&mut rt, "kobo-update-size");
                click(&mut rt, "kobo-kepubify");
                click(&mut rt, "kobo-save-epub-settings");
                assert!(rt.state.devices.kobo_epub.is_none());
                let saved: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                assert_eq!(
                    saved["format_map"],
                    serde_json::json!(["epub", "kepub", "pdf"])
                );
                assert_eq!(saved["kepubify"], false);
                assert_eq!(saved["modify_css"], true);
                assert_eq!(saved["affect_hyphenation"], true);
                assert_eq!(saved["disable_hyphenation"], true);
                assert_eq!(saved["override_kobo_replace_existing"], false);
                assert_eq!(saved["hyphenation_min_chars"], 6);
                assert_eq!(saved["save_template"], "Books/{title}");
                assert_eq!(saved["letterbox_fs_covers_color"], "#123abc");
            }
        }
    }
}
