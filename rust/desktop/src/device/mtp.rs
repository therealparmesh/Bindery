use crate::{
    State, Update, dialog,
    ui::{button, muted, section},
};
use calibre_devices::mtp::{self, CatalogueBook, Entry, Reader, ReaderInfo, Volume};
use rune::{
    El, FileDialogOptions, TextEdit, Tx, col, row, text_input,
    tok::{Theme, type_},
};

#[derive(Default)]
pub(super) struct Panel {
    devices: Vec<ReaderInfo>,
    usb: Vec<calibre_devices::UsbReader>,
    live: Option<Browser>,
    rename: Option<TextEdit>,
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
    Scan(Vec<ReaderInfo>, Vec<calibre_devices::UsbReader>),
    Page(Browser),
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
            Response::Scan(devices, usb) => {
                // Only auto-open volumes with both a unique USB match and evidence
                // identifying the storage slot, independent of Linux mount order.
                let automatic = match usb.as_slice() {
                    [reader] if reader.mounts.len() == 1 && reader.candidates.len() == 1 => {
                        let d = &reader.candidates[0];
                        let path = &reader.mounts[0];
                        d.profile
                            .as_ref()
                            .filter(|p| p.standalone() || p.reader_catalogue())
                            .and_then(|p| {
                                let info =
                                    std::fs::read(path.join("driveinfo.calibre")).ok().and_then(
                                        |v| serde_json::from_slice::<serde_json::Value>(&v).ok(),
                                    );
                                let store = match info
                                    .as_ref()
                                    .and_then(|v| v["location_code"].as_str())
                                {
                                    Some("main") => Some(calibre_devices::folder::Storage::Main),
                                    Some("A" | "carda") => {
                                        Some(calibre_devices::folder::Storage::CardA)
                                    }
                                    Some("B" | "cardb") => {
                                        Some(calibre_devices::folder::Storage::CardB)
                                    }
                                    _ if (p.kobo()
                                        && path.join(".kobo/KoboReader.sqlite").is_file())
                                        || (p.config.starts_with("KINDLE")
                                            && path.join("system").is_dir()
                                            && path.join("documents").is_dir()) =>
                                    {
                                        Some(calibre_devices::folder::Storage::Main)
                                    }
                                    _ => None,
                                }?;
                                if p.config == "PRS505"
                                    && store != calibre_devices::folder::Storage::Main
                                {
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
                            })
                    }
                    _ => None,
                };
                self.devices.mtp = Panel {
                    devices,
                    usb,
                    live: None,
                    rename: None,
                };
                self.message =
                    if self.devices.mtp.devices.is_empty() && self.devices.mtp.usb.is_empty() {
                        "No matching USB readers found".into()
                    } else {
                        String::new()
                    };
                if let Some((path, model)) = automatic {
                    self.read_mounted(path, Some(model));
                }
            }
            Response::Page(browser) => {
                self.devices.mtp.rename = None;
                self.devices.mtp.live = Some(browser);
                self.message.clear();
            }
        }
    }
    fn open_mtp(&mut self, location: u64) {
        let library = self.root();
        self.run("Connecting to MTP reader…", move || {
            let device = Reader::open(location).map_err(|e| e.to_string())?;
            let uuid = library
                .as_deref()
                .map(calibre_devices::folder::library_uuid)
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
                    calibre_catalogue::import_file(&root, &local).map_err(|e| e.to_string())?;
                Ok(Update::Catalogue(
                    crate::Library::open(&root)?,
                    warning.unwrap_or_else(|| format!("Added {}", entry.name)),
                ))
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
                    s.run("Receiving MTP book…", move || {
                        reader
                            .download(volume, &entry, &to)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Notice(format!("Saved {}", to.display())))
                    })
                }
            },
        );
    }
}
pub(super) fn view(s: &State, t: Theme) -> El {
    let panel = &s.devices.mtp;
    let mut section_ui = col()
        .w_full()
        .gap(5.)
        .child(section("USB READERS", t))
        .child(button(
            "physical",
            "Find USB and MTP readers",
            t,
            !s.busy,
            |s, _| {
                s.run("Identifying USB readers…", || {
                    Ok(Update::Mtp(Response::Scan(
                        mtp::readers().map_err(|e| e.to_string())?,
                        calibre_devices::connected_usb().map_err(|e| e.to_string())?,
                    )))
                })
            },
        ));
    for (i, device) in panel.usb.iter().enumerate() {
        section_ui = section_ui.child(muted(&device.label, t));
        for (j, driver) in device.candidates.iter().enumerate() {
            let Some(profile) = &driver.profile else {
                continue;
            };
            if profile.reader_catalogue() && !profile.standalone() {
                let model = super::Mounted {
                    name: driver.name.clone(),
                    profile: Box::new(profile.clone()),
                    storage: calibre_devices::folder::Storage::Main,
                };
                section_ui = section_ui.child(button(
                    &format!("mount-db-{i}-{j}"),
                    &format!("Browse {} library (read-only)", driver.name),
                    t,
                    !s.busy,
                    move |s, tx| s.open_mounted(Some(model.clone()), tx),
                ));
                continue;
            }
            if !profile.standalone() {
                section_ui = section_ui.child(muted(
                    format!("{} · dedicated device integration pending", driver.name),
                    t,
                ));
                continue;
            }
            for (slot, label, storage) in [
                (0, "main storage", calibre_devices::folder::Storage::Main),
                (1, "card A", calibre_devices::folder::Storage::CardA),
                (2, "card B", calibre_devices::folder::Storage::CardB),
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
                    section_ui = section_ui.child(button(
                        &format!("found-mount-{i}-{j}-{slot}-{n}"),
                        &format!("Use {} as {label} for {}", path.display(), driver.name),
                        t,
                        !s.busy,
                        move |s, tx| s.choose_storage(path.clone(), Some(model.clone()), tx),
                    ));
                }
                section_ui = section_ui.child(button(
                    &format!("mount-{i}-{j}-{slot}"),
                    &format!("Choose {label} for {}", driver.name),
                    t,
                    !s.busy,
                    move |s, tx| s.open_mounted(Some(model.clone()), tx),
                ));
            }
        }
    }
    for device in &panel.devices {
        let id = device.location;
        section_ui = section_ui.child(button(
            &format!("mtp-reader-{id}"),
            &format!("Connect to {}", device.label),
            t,
            !s.busy,
            move |s, _| s.open_mtp(id),
        ));
    }
    let Some(browser) = &panel.live else {
        return section_ui;
    };
    if let Some(warning) = &browser.catalogue_warning {
        section_ui = section_ui.child(muted(warning.clone(), t));
    }
    if let Some(warning) = &browser.device.cover_warning {
        section_ui = section_ui.child(muted(warning.clone(), t));
    }
    section_ui = section_ui.child(button(
        "mtp-disconnect",
        "Disconnect MTP reader",
        t,
        !s.busy,
        |s, _| s.devices.mtp.live = None,
    ));
    let Some(volume) = &browser.volume else {
        for volume in &browser.volumes {
            let volume = volume.clone();
            let mut next = browser.clone();
            next.volume = Some(volume.clone());
            section_ui = section_ui.child(button(
                &format!("mtp-volume-{}", volume.id),
                &volume.label,
                t,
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
    section_ui = section_ui.child(muted(path, t));
    if let Some(name) = browser.device.storage_name(volume.id) {
        section_ui = section_ui.child(muted(format!("Storage name · {name}"), t));
        if let Some(edit) = &panel.rename {
            section_ui = section_ui.child(
                row()
                    .gap(6.)
                    .child(
                        text_input(edit, type_::BODY)
                            .key("mtp-storage-name")
                            .label("Storage name")
                            .single_line()
                            .w(180.)
                            .h(32.)
                            .fill(t.card)
                            .color(t.text)
                            .on_edit(|s: &mut State| s.devices.mtp.rename.as_mut().unwrap()),
                    )
                    .child(button(
                        "mtp-save-name",
                        "Save name",
                        t,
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
                    )),
            );
        } else if volume.writable {
            section_ui = section_ui.child(button(
                "mtp-rename",
                "Rename storage",
                t,
                !s.busy,
                move |s, _| s.devices.mtp.rename = Some(TextEdit::new(name.clone())),
            ));
        }
    }

    section_ui = section_ui.child(button(
        "mtp-view",
        if browser.catalogue {
            "Browse folders"
        } else {
            "Browse book catalogue"
        },
        t,
        !s.busy,
        |s, _| {
            let Some(mut next) = s.devices.mtp.live.clone() else {
                return;
            };
            next.catalogue = !next.catalogue;
            next.path.clear();
            s.run("Reading storage…", move || next.reload())
        },
    ));
    section_ui = section_ui.child(button("mtp-parent", "Up", t, !s.busy, |s, _| {
        let Some(mut next) = s.devices.mtp.live.clone() else {
            return;
        };
        if next.path.pop().is_none() {
            next.volume = None;
        }
        s.run("Reading storage…", move || next.reload());
    }));
    if browser.catalogue {
        section_ui = section_ui.child(button(
            "mtp-refresh",
            "Refresh book catalogue",
            t,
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
    if volume.writable
        && let Some(book) = s.book()
    {
        section_ui = section_ui.child(button(
            "mtp-send",
            &if browser.device.is_kindle() {
                format!("Send “{}” to Kindle", book.title)
            } else {
                format!("Send “{}” to reader", book.title)
            },
            t,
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
                s.device_send(
                    browser.device.formats(),
                    false,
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
            },
        ));
    }
    if volume.writable
        && !browser.device.is_kindle()
        && !browser.path.is_empty()
        && s.book().is_some()
    {
        section_ui = section_ui.child(button(
            "mtp-send-folder",
            "Send to this folder",
            t,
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
                s.device_send(
                    browser.device.formats(),
                    false,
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
                t,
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
                    t,
                ));
            }
            let mut actions = row()
                .gap(6.)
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
                    t,
                    !s.busy,
                    move |s, tx| s.download_mtp(index, tx, false),
                ))
                .child(button(
                    &format!("mtp-import-{id}"),
                    "Add to library",
                    t,
                    !s.busy && s.library.is_some(),
                    move |s, tx| s.download_mtp(index, tx, true),
                ));
            if volume.writable {
                if browser.pending_remove == Some(id) {
                    actions = actions
                        .child(button(
                            &format!("mtp-confirm-{id}"),
                            &format!("Remove “{name}” from reader?"),
                            t,
                            !s.busy,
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
                            "Keep book",
                            t,
                            !s.busy,
                            |s, _| {
                                if let Some(b) = s.devices.mtp.live.as_mut() {
                                    b.pending_remove = None;
                                }
                            },
                        ));
                } else {
                    actions = actions.child(button(
                        &format!("mtp-remove-{id}"),
                        "Remove from reader",
                        t,
                        !s.busy,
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
    section_ui
}
