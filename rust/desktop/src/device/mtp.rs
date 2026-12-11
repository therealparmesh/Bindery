use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, danger_button, filled_button, heading, muted,
        segmented_control, text_field, tonal_button,
    },
};
use bindery_devices::mtp::{self, CatalogueBook, Entry, Reader, ReaderInfo, Volume};
use rune::{El, FileDialogOptions, TextEdit, Tx, row};

#[derive(Default)]
pub(super) struct Panel {
    devices: Vec<ReaderInfo>,
    usb: Vec<bindery_devices::UsbReader>,
    live: Option<Browser>,
    rename: Option<TextEdit>,
}
impl Panel {
    pub(super) fn is_connected(&self) -> bool {
        self.live.is_some()
    }
    pub(super) fn connected_label(&self) -> Option<String> {
        let browser = self.live.as_ref()?;
        Some(
            browser
                .volume
                .as_ref()
                .map(|v| v.label.clone())
                .unwrap_or_else(|| "MTP reader".into()),
        )
    }
    pub(super) fn books(&self) -> &[CatalogueBook] {
        self.live.as_ref().map_or(&[], |b| b.books.as_slice())
    }
}
#[derive(Clone)]
pub(crate) struct Browser {
    device: Reader,
    volumes: Vec<Volume>,
    volume: Option<Volume>,
    path: Vec<(u64, String)>,
    entries: Vec<Entry>,
    catalogue: bool,
    books: Vec<CatalogueBook>,
    catalogue_warning: Option<String>,
    pending_remove: Option<u64>,
}
pub(crate) enum Response {
    Scan(
        Vec<ReaderInfo>,
        Vec<bindery_devices::UsbReader>,
        Option<(std::path::PathBuf, super::Mounted)>,
    ),
    Page(Browser),
}

fn detect_automatic_mount(
    usb: &[bindery_devices::UsbReader],
) -> Option<(std::path::PathBuf, super::Mounted)> {
    // Only auto-open volumes with both a unique USB match and evidence
    // identifying the storage slot, independent of Linux mount order.
    let [reader] = usb else { return None };
    if reader.mounts.len() != 1 || reader.candidates.len() != 1 {
        return None;
    }
    let d = &reader.candidates[0];
    let path = &reader.mounts[0];
    let p = d
        .profile
        .as_ref()
        .filter(|p| p.standalone() || p.reader_catalogue())?;
    let info = std::fs::read(path.join("driveinfo.calibre"))
        .or_else(|_| std::fs::read(path.join(".driveinfo.calibre")))
        .ok()
        .and_then(|v| serde_json::from_slice::<serde_json::Value>(&v).ok());
    let store = match info.as_ref().and_then(|v| v["location_code"].as_str()) {
        Some("main") => Some(bindery_devices::folder::Storage::Main),
        Some("A" | "carda") => Some(bindery_devices::folder::Storage::CardA),
        Some("B" | "cardb") => Some(bindery_devices::folder::Storage::CardB),
        _ if (p.kobo() && path.join(".kobo/KoboReader.sqlite").is_file())
            || (p.config.starts_with("KINDLE")
                && path.join("system").is_dir()
                && path.join("documents").is_dir()) =>
        {
            Some(bindery_devices::folder::Storage::Main)
        }
        _ => None,
    }?;
    if p.config == "PRS505" && store != bindery_devices::folder::Storage::Main {
        return None;
    }
    Some((
        path.clone(),
        super::Mounted {
            name: d.name.clone(),
            profile: Box::new(p.clone()),
            storage: store,
        },
    ))
}

impl Browser {
    fn parent(&self) -> Option<u64> {
        self.path.last().map(|(id, _)| *id)
    }
    fn reload(mut self) -> Result<Update, String> {
        self.pending_remove = None;
        self.books.clear();
        self.entries = match &self.volume {
            Some(v) if self.catalogue => {
                self.books = self.device.catalogue(v.id).map_err(|e| e.to_string())?;
                self.books.iter().map(|b| b.entry.clone()).collect()
            }
            Some(v) => self
                .device
                .list(v.id, self.parent())
                .map_err(|e| e.to_string())?,
            None => vec![],
        };
        Ok(Update::Mtp(Response::Page(self)))
    }
}

impl State {
    pub(crate) fn apply_mtp(&mut self, r: Response) {
        match r {
            Response::Scan(devices, usb, automatic) => {
                self.devices.mtp = Panel {
                    devices,
                    usb,
                    live: None,
                    rename: None,
                };
                self.sync_on_device_filter();
                if self.devices.mtp.devices.is_empty() && self.devices.mtp.usb.is_empty() {
                    self.set_error("No matching USB readers found.");
                } else {
                    self.clear_message();
                }
                if let Some((path, model)) = automatic {
                    self.read_mounted(path, Some(model));
                }
            }
            Response::Page(browser) => {
                self.devices.mtp.rename = None;
                self.devices.mtp.live = Some(browser);
                self.sync_on_device_filter();
                self.clear_message();
            }
        }
    }
    pub(super) fn send_mtp_default(&mut self) {
        let (Some(browser), Some(root), Some(id)) =
            (self.devices.mtp.live.clone(), self.root(), self.selected)
        else {
            return;
        };
        let Some(volume_id) = browser
            .volume
            .as_ref()
            .filter(|v| v.writable)
            .or_else(|| browser.volumes.iter().find(|v| v.writable))
            .map(|v| v.id)
        else {
            return;
        };
        let formats_device = browser.device.clone();
        self.device_send(
            move || formats_device.formats(),
            super::convert::SendTarget::Mtp,
            "Sending MTP book…",
            move || {
                let book = browser
                    .device
                    .library_book(&root, id)
                    .map_err(|e| e.to_string())?;
                browser
                    .device
                    .send_default(volume_id, &book)
                    .map_err(|e| e.to_string())?;
                browser.reload()
            },
        );
    }
    fn open_mtp(&mut self, location: u64) {
        let library = self.root();
        self.run("Connecting to MTP reader…", move || {
            let device = Reader::open(location).map_err(|e| e.to_string())?;
            let uuid = library
                .as_deref()
                .map(bindery_devices::folder::library_uuid)
                .transpose()
                .map_err(|e| e.to_string())?;
            let catalogue_warning = device
                .connect_catalogue(uuid.as_deref())
                .err()
                .map(|e| format!("Reader catalogue: {e}"));
            let volumes = device.volumes().map_err(|e| e.to_string())?;
            Ok(Update::Mtp(Response::Page(Browser {
                device,
                volumes,
                volume: None,
                path: vec![],
                entries: vec![],
                catalogue: catalogue_warning.is_none(),
                books: vec![],
                catalogue_warning,
                pending_remove: None,
            })))
        })
    }
    fn download_mtp(&mut self, index: usize, tx: &mut Tx, import: bool) {
        let Some(browser) = self.devices.mtp.live.as_ref() else {
            return;
        };
        let Some(volume) = browser.volume.as_ref().map(|v| v.id) else {
            return;
        };
        let Some(entry) = browser.entries.get(index).cloned() else {
            return;
        };
        let filename = browser
            .books
            .get(index)
            .map(|b| b.filename.as_str())
            .unwrap_or(&entry.name);
        let name = std::path::Path::new(filename)
            .file_name()
            .map(|n| n.to_string_lossy().into());
        let reader = browser.device.clone();
        if import {
            let Some(root) = self.root() else { return };
            let Some(filename) = name else { return };
            self.run("Adding MTP book to library…", move || {
                let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let local = temp.path().join(filename);
                reader
                    .download(volume, &entry, &local)
                    .map_err(|e| e.to_string())?;
                let (_, warning) =
                    bindery_catalogue::import_file(&root, &local).map_err(|e| e.to_string())?;
                let (msg, level) = match warning {
                    Some(w) => (w, crate::theme::StatusLevel::Info),
                    None => (
                        format!("Added “{}”.", entry.name),
                        crate::theme::StatusLevel::Success,
                    ),
                };
                Ok(Update::Catalogue(crate::Library::open(&root)?, msg, level))
            });
            return;
        }
        tx.save_file(
            FileDialogOptions {
                file_name: name,
                ..dialog("Save a book from your MTP reader")
            },
            move |s: &mut State, answer, _| {
                if let Some(to) = s.picked(answer) {
                    let reader = reader.clone();
                    let entry = entry.clone();
                    let library = s.root();
                    s.run("Receiving MTP book…", move || {
                        let to = crate::actions::export_destination(library.as_deref(), &to)?;
                        reader
                            .download(volume, &entry, &to)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Notice(
                            format!("Saved {}.", to.display()),
                            crate::theme::StatusLevel::Success,
                        ))
                    })
                }
            },
        );
    }
}
pub(super) fn view(s: &State, p: Palette) -> El {
    let panel = &s.devices.mtp;
    let mut section_ui = card(p)
        .child(heading("USB & MTP readers", 17., p))
        .child(muted(
            "Scan connected Kindle, Kobo, Sony, NOOK, Android, and MTP e-readers.",
            p,
        ))
        .child(row().child(tonal_button(
            "physical",
            "Find USB and MTP readers",
            p,
            !s.busy,
            |s, _| {
                s.run("Identifying USB readers…", || {
                    let readers = mtp::readers().map_err(|e| e.to_string())?;
                    let usb = bindery_devices::connected_usb().map_err(|e| e.to_string())?;
                    let automatic = detect_automatic_mount(&usb);
                    Ok(Update::Mtp(Response::Scan(readers, usb, automatic)))
                })
            },
        )));
    for (i, device) in panel.usb.iter().enumerate() {
        section_ui = section_ui.child(muted(&device.label, p));
        for (j, driver) in device.candidates.iter().enumerate() {
            let Some(profile) = &driver.profile else {
                continue;
            };
            if profile.reader_catalogue() && !profile.standalone() {
                let model = super::Mounted {
                    name: driver.name.clone(),
                    profile: Box::new(profile.clone()),
                    storage: bindery_devices::folder::Storage::Main,
                };
                section_ui = section_ui.child(button(
                    &format!("mount-db-{i}-{j}"),
                    &format!("Browse {} library (read-only)", driver.name),
                    p,
                    !s.busy,
                    move |_, tx| State::open_mounted(Some(model.clone()), tx),
                ));
                continue;
            }
            if !profile.standalone() {
                section_ui = section_ui.child(muted(
                    format!("{} · use mounted folder or MTP storage", driver.name),
                    p,
                ));
                continue;
            }
            for (slot, label, storage) in [
                (0, "main storage", bindery_devices::folder::Storage::Main),
                (1, "card A", bindery_devices::folder::Storage::CardA),
                (2, "card B", bindery_devices::folder::Storage::CardB),
            ] {
                if (profile.kobo() || profile.config == "PRST1") && slot == 2 {
                    continue;
                }
                let model = super::Mounted {
                    name: driver.name.clone(),
                    profile: Box::new(profile.clone()),
                    storage,
                };
                for (n, path) in device.mounts.iter().enumerate() {
                    let path = path.clone();
                    let model = model.clone();
                    section_ui = section_ui.child(tonal_button(
                        &format!("found-mount-{i}-{j}-{slot}-{n}"),
                        &format!("Use {} as {label} for {}", path.display(), driver.name),
                        p,
                        !s.busy,
                        move |s, tx| s.choose_storage(path.clone(), Some(model.clone()), tx),
                    ));
                }
                section_ui = section_ui.child(button(
                    &format!("mount-{i}-{j}-{slot}"),
                    &format!("Choose {label} for {}", driver.name),
                    p,
                    !s.busy,
                    move |_, tx| State::open_mounted(Some(model.clone()), tx),
                ));
            }
        }
    }
    for device in &panel.devices {
        let id = device.location;
        section_ui = section_ui.child(filled_button(
            &format!("mtp-reader-{id}"),
            &format!("Connect to {}", device.label),
            p,
            !s.busy,
            move |s, _| s.open_mtp(id),
        ));
    }
    let Some(browser) = &panel.live else {
        return section_ui;
    };
    if let Some(warning) = &browser.catalogue_warning {
        section_ui = section_ui.child(muted(warning.clone(), p));
    }
    if let Some(warning) = &browser.device.cover_warning {
        section_ui = section_ui.child(muted(warning.clone(), p));
    }
    section_ui = section_ui.child(danger_button(
        "mtp-disconnect",
        "Disconnect MTP reader",
        p,
        !s.busy,
        false,
        |s, _| {
            s.devices.mtp.live = None;
            s.devices.mtp.rename = None;
            s.sync_on_device_filter();
        },
    ));
    let Some(volume) = &browser.volume else {
        for volume in &browser.volumes {
            let volume = volume.clone();
            let mut next = browser.clone();
            next.volume = Some(volume.clone());
            section_ui = section_ui.child(tonal_button(
                &format!("mtp-volume-{}", volume.id),
                &volume.label,
                p,
                !s.busy,
                move |s, _| {
                    let next = next.clone();
                    s.run("Reading storage…", move || next.reload());
                },
            ));
        }
        return section_ui;
    };
    let path = std::iter::once(volume.label.as_str())
        .chain(browser.path.iter().map(|(_, s)| s.as_str()))
        .collect::<Vec<_>>()
        .join(" / ");
    section_ui = section_ui.child(badge(path, BadgeTone::Neutral, p));
    if let Some(name) = browser.device.storage_name(volume.id) {
        section_ui = section_ui.child(muted(format!("Storage name · {name}"), p));
        if let Some(edit) = &panel.rename {
            section_ui = section_ui.child(
                row()
                    .gap(6.)
                    .center_y()
                    .child(
                        text_field(
                            edit,
                            "mtp-storage-name",
                            "Storage name",
                            "Storage name…",
                            p,
                            !s.busy,
                            |s: &mut State| {
                                s.devices.mtp.rename.as_mut().unwrap_or(&mut s.scratch_edit)
                            },
                        )
                        .w(200.),
                    )
                    .child(filled_button(
                        "mtp-save-name",
                        "Save name",
                        p,
                        !s.busy && !edit.text.trim().is_empty(),
                        |s, _| {
                            let (Some(next), Some(edit)) =
                                (s.devices.mtp.live.clone(), s.devices.mtp.rename.as_ref())
                            else {
                                return;
                            };
                            let Some(id) = next.volume.as_ref().map(|v| v.id) else {
                                return;
                            };
                            let name = edit.text.clone();
                            s.run("Saving reader storage name…", move || {
                                next.device
                                    .rename_storage(id, &name)
                                    .map_err(|e| e.to_string())?;
                                next.reload()
                            })
                        },
                    ))
                    .child(button("mtp-cancel-name", "Cancel", p, !s.busy, |s, _| {
                        s.devices.mtp.rename = None
                    })),
            );
        } else if volume.writable {
            section_ui = section_ui.child(button(
                "mtp-rename",
                "Rename storage",
                p,
                !s.busy,
                move |s, _| s.devices.mtp.rename = Some(TextEdit::new(name.clone())),
            ));
        }
    }

    let mut nav_bar = row()
        .gap(6.)
        .center_y()
        .flex_wrap()
        .child(segmented_control(
            "mtp-view",
            "MTP browser mode",
            &["Book catalogue", "Folders"],
            usize::from(!browser.catalogue),
            p,
            !s.busy,
            |s, idx, _| {
                let want_catalogue = idx == 0;
                let Some(mut next) = s.devices.mtp.live.clone() else {
                    return;
                };
                if next.catalogue == want_catalogue {
                    return;
                }
                next.catalogue = want_catalogue;
                next.path.clear();
                s.run("Reading storage…", move || next.reload());
            },
        ))
        .child(button("mtp-parent", "Up", p, !s.busy, |s, _| {
            let Some(mut next) = s.devices.mtp.live.clone() else {
                return;
            };
            if next.path.pop().is_none() {
                next.volume = None;
            }
            s.run("Reading storage…", move || next.reload());
        }));
    if browser.catalogue {
        nav_bar = nav_bar.child(button(
            "mtp-refresh",
            "Refresh book catalogue",
            p,
            !s.busy,
            |s, _| {
                let Some(next) = s.devices.mtp.live.clone() else {
                    return;
                };
                let Some(volume) = next.volume.as_ref().map(|v| v.id) else {
                    return;
                };
                s.run("Refreshing book catalogue…", move || {
                    next.device
                        .refresh_catalogue(volume)
                        .map_err(|e| e.to_string())?;
                    next.reload()
                })
            },
        ));
    }
    section_ui = section_ui.child(nav_bar);

    if volume.writable
        && let Some(book) = s.book()
    {
        section_ui = section_ui.child(filled_button(
            "mtp-send",
            &if browser.device.is_kindle() {
                format!("Send “{}” to Kindle", book.title)
            } else {
                format!("Send “{}” to reader", book.title)
            },
            p,
            !s.busy,
            |s, _| s.send_mtp_default(),
        ));
    }
    if volume.writable
        && !browser.device.is_kindle()
        && !browser.path.is_empty()
        && s.book().is_some()
    {
        section_ui = section_ui.child(tonal_button(
            "mtp-send-folder",
            "Send to this folder",
            p,
            !s.busy,
            |s, _| {
                let (Some(browser), Some(root), Some(id)) =
                    (s.devices.mtp.live.clone(), s.root(), s.selected)
                else {
                    return;
                };
                let Some(volume_id) = browser.volume.as_ref().map(|v| v.id) else {
                    return;
                };
                let formats_device = browser.device.clone();
                s.device_send(
                    move || formats_device.formats(),
                    super::convert::SendTarget::Mtp,
                    "Sending book to selected folder…",
                    move || {
                        let book = browser
                            .device
                            .library_book(&root, id)
                            .map_err(|e| e.to_string())?;
                        browser
                            .device
                            .send(volume_id, browser.parent(), &book)
                            .map_err(|e| e.to_string())?;
                        browser.reload()
                    },
                );
            },
        ));
    }
    for (index, entry) in browser.entries.iter().enumerate() {
        let id = entry.id;
        let name = entry.name.clone();
        if entry.folder {
            section_ui = section_ui.child(button(
                &format!("mtp-dir-{id}"),
                &format!("{name} /"),
                p,
                !s.busy,
                move |s, _| {
                    let Some(mut next) = s.devices.mtp.live.clone() else {
                        return;
                    };
                    next.path.push((id, name.clone()));
                    s.run("Reading folder…", move || next.reload());
                },
            ));
        } else {
            if let Some(book) = browser.books.get(index) {
                section_ui = section_ui.child(muted(
                    format!("{} · {}", book.title, book.authors.join(" & ")),
                    p,
                ));
            }
            let mut actions = row()
                .gap(6.)
                .flex_wrap()
                .child(button(
                    &format!("mtp-save-{id}"),
                    &format!(
                        "Save {}",
                        browser
                            .books
                            .get(index)
                            .map(|b| b.filename.as_str())
                            .unwrap_or(&name)
                    ),
                    p,
                    !s.busy,
                    move |s, tx| s.download_mtp(index, tx, false),
                ))
                .child(tonal_button(
                    &format!("mtp-import-{id}"),
                    "Add to library",
                    p,
                    !s.busy && s.library.is_some(),
                    move |s, tx| s.download_mtp(index, tx, true),
                ));
            if volume.writable {
                if browser.pending_remove == Some(id) {
                    actions = actions
                        .child(danger_button(
                            &format!("mtp-confirm-{id}"),
                            &format!("Remove “{name}” from reader?"),
                            p,
                            !s.busy,
                            true,
                            move |s, _| {
                                let Some(browser) = s.devices.mtp.live.clone() else {
                                    return;
                                };
                                let Some(entry) =
                                    browser.entries.iter().find(|e| e.id == id).cloned()
                                else {
                                    return;
                                };
                                let Some(volume) = browser.volume.as_ref() else {
                                    return;
                                };
                                let volume = volume.id;
                                s.run("Removing book from reader…", move || {
                                    let folders = browser
                                        .books
                                        .iter()
                                        .find(|b| b.entry.id == entry.id)
                                        .map(|b| b.folders.as_slice())
                                        .unwrap_or(&browser.path);
                                    browser
                                        .device
                                        .remove(volume, folders, &entry)
                                        .map_err(|e| e.to_string())?;
                                    browser.reload()
                                });
                            },
                        ))
                        .child(button(
                            &format!("mtp-keep-{id}"),
                            "Cancel",
                            p,
                            !s.busy,
                            |s, _| {
                                if let Some(b) = s.devices.mtp.live.as_mut() {
                                    b.pending_remove = None;
                                }
                            },
                        ));
                } else {
                    actions = actions.child(danger_button(
                        &format!("mtp-remove-{id}"),
                        "Remove from reader…",
                        p,
                        !s.busy,
                        false,
                        move |s, _| {
                            if let Some(b) = s.devices.mtp.live.as_mut() {
                                b.pending_remove = Some(id);
                            }
                        },
                    ));
                }
            }
            section_ui = section_ui.child(actions);
        }
    }
    if browser.entries.is_empty() {
        section_ui = section_ui.child(muted("No books or files found in this location.", p));
    }
    section_ui
}
