use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, danger_button, field_label, filled_button, heading, muted,
        segmented_control, text_field, title_sm, tonal_button,
    },
};
use bindery_devices::mtp::{self, CatalogueBook, Entry, Reader, ReaderInfo, Volume};
use rune::{El, FileDialogOptions, TextEdit, Tx, col, row};

#[derive(Default)]
pub(super) struct Panel {
    devices: Vec<ReaderInfo>,
    ignored: Vec<(String, String)>,
    usb: Vec<bindery_devices::UsbReader>,
    live: Option<Browser>,
    rename: Option<TextEdit>,
    scanned: bool,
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
                .unwrap_or_else(|| "USB reader".into()),
        )
    }
    pub(super) fn books(&self) -> &[CatalogueBook] {
        self.live.as_ref().map_or(&[], |b| b.books.as_slice())
    }
    pub(super) fn dismiss_inline_state(&mut self) -> bool {
        let had_remove = self
            .live
            .as_mut()
            .and_then(|browser| browser.pending_remove.take())
            .is_some();
        let had_rename = self.rename.take().is_some();
        had_remove || had_rename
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
    selected: Option<usize>,
    pending_remove: Option<u64>,
}
pub(crate) enum Response {
    Scan(
        Vec<ReaderInfo>,
        Vec<(String, String)>,
        Vec<bindery_devices::UsbReader>,
        Option<(std::path::PathBuf, super::Mounted)>,
    ),
    Page(Browser, Option<String>),
    Ignored(Vec<(String, String)>, bool),
}

fn detect_automatic_mount(
    usb: &[bindery_devices::UsbReader],
) -> Option<(std::path::PathBuf, super::Mounted)> {
    // Only auto-open volumes with both a unique USB match and evidence
    // identifying the storage slot, independent of Linux mount order.
    let [reader] = usb else { return None };
    let [d] = reader.candidates.as_slice() else {
        return None;
    };
    let p = d.profile.as_ref()?;
    let (path, store) = match (reader.mounts.as_slice(), reader.slots.as_slice()) {
        ([path], [Some(slot)]) => (path, *slot),
        (paths, slots)
            if (2..=3).contains(&paths.len())
                && paths.len() == slots.len()
                && slots.iter().all(Option::is_some) =>
        {
            use bindery_devices::folder::Storage::Main;
            let index = slots.iter().position(|s| *s == Some(Main))?;
            (&paths[index], Main)
        }
        _ => return None,
    };
    if p.config == "PRS505" && store != bindery_devices::folder::Storage::Main {
        return None;
    }
    Some((
        path.clone(),
        super::Mounted {
            name: p.gui_name.clone(),
            profile: Box::new(p.clone()),
            storage: store,
        },
    ))
}

#[cfg(test)]
#[test]
fn auto_open_three_volumes_uses_identified_main() {
    use bindery_devices::{
        UsbReader,
        folder::Storage::{CardA, CardB, Main},
    };
    let driver = bindery_devices::DRIVERS
        .iter()
        .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "PRS505"))
        .unwrap()
        .clone();
    let mut reader = UsbReader {
        label: "Sony".into(),
        candidates: vec![driver],
        mounts: vec!["a".into(), "main".into(), "b".into()],
        slots: vec![Some(CardA), Some(Main), Some(CardB)],
    };
    let (path, model) = detect_automatic_mount(std::slice::from_ref(&reader)).unwrap();
    assert_eq!(path, std::path::Path::new("main"));
    assert_eq!(model.storage, Main);
    reader.slots[2] = None;
    assert!(detect_automatic_mount(&[reader]).is_none());
}

impl Browser {
    fn parent(&self) -> Option<u64> {
        self.path.last().map(|(id, _)| *id)
    }
    fn reload(self) -> Result<Update, String> {
        self.reload_with_notice(None)
    }
    fn reload_with_notice(mut self, notice: Option<String>) -> Result<Update, String> {
        self.selected = None;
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
        Ok(Update::Mtp(Response::Page(self, notice)))
    }
}

impl State {
    pub(crate) fn apply_mtp(&mut self, r: Response) {
        match r {
            Response::Scan(devices, ignored, usb, automatic) => {
                self.devices.mtp = Panel {
                    devices,
                    ignored,
                    usb,
                    live: None,
                    rename: None,
                    scanned: true,
                };
                self.sync_on_device_filter();
                if self.devices.mtp.devices.is_empty() && self.devices.mtp.usb.is_empty() {
                    self.set_info(
                        "No USB e-readers found. Make sure your reader is plugged in and unlocked, then scan again.",
                    );
                } else {
                    self.clear_message();
                }
                if let Some((path, model)) = automatic {
                    self.read_mounted(path, Some(model));
                }
            }
            Response::Ignored(ignored, disconnected) => {
                self.devices.mtp.ignored = ignored;
                if disconnected {
                    self.devices.mtp.devices.clear();
                    self.devices.mtp.live = None;
                    self.devices.mtp.rename = None;
                    self.sync_on_device_filter();
                    self.set_info("Reader disconnected and ignored.");
                } else {
                    self.set_info("Reader restored. Scan again to connect.");
                }
            }
            Response::Page(browser, notice) => {
                self.devices.mtp.rename = None;
                self.devices.mtp.live = Some(browser);
                self.sync_on_device_filter();
                if let Some(msg) = notice {
                    self.set_success(msg);
                } else {
                    self.clear_message();
                }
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
        let title = self.book().map(|b| b.title.clone()).unwrap_or_default();
        self.device_send(
            move || formats_device.formats(),
            super::convert::SendTarget::Mtp,
            "Sending book to reader…",
            move || {
                let book = browser
                    .device
                    .library_book(&root, id)
                    .map_err(|e| e.to_string())?;
                browser
                    .device
                    .send_default(volume_id, &book)
                    .map_err(|e| e.to_string())?;
                let notice = if title.trim().is_empty() {
                    "Sent book to reader.".into()
                } else {
                    format!("Sent “{title}” to reader.")
                };
                browser.reload_with_notice(Some(notice))
            },
        );
    }
    fn ignore_mtp(&mut self, serial: String, ignore: bool) {
        self.run("Saving reader settings…", move || {
            mtp::set_ignored(&serial, ignore).map_err(|e| e.to_string())?;
            let ignored = mtp::ignored_readers().map_err(|e| e.to_string())?;
            Ok(Update::Mtp(Response::Ignored(ignored, ignore)))
        });
    }
    fn open_mtp(&mut self, location: u64) {
        let library = self.root();
        self.run("Connecting to reader…", move || {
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
            Ok(Update::Mtp(Response::Page(
                Browser {
                    device,
                    volumes,
                    volume: None,
                    path: vec![],
                    entries: vec![],
                    catalogue: catalogue_warning.is_none(),
                    books: vec![],
                    catalogue_warning,
                    selected: None,
                    pending_remove: None,
                },
                None,
            )))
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
            self.run("Adding book to library…", move || {
                let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let local = temp.path().join(filename);
                let local = reader
                    .stage_import(volume, &entry, &local)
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
                ..dialog("Save book from reader")
            },
            move |s: &mut State, answer, _| {
                if let Some(to) = s.picked(answer) {
                    let reader = reader.clone();
                    let entry = entry.clone();
                    let library = s.root();
                    s.run("Saving book from reader…", move || {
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
    let kit = crate::theme::kit_ref(p);
    let panel = &s.devices.mtp;
    let mut section_ui = card(p)
        .child(heading("USB e-readers", 17., p))
        .child(muted(
            "Scan for connected Kindle, Kobo, Sony, NOOK, and Android e-readers.",
            p,
        ))
        .child(row().child(tonal_button(
            "physical",
            "Scan for USB readers",
            p,
            !s.busy,
            |s, _| {
                s.run("Scanning for USB readers…", || {
                    let readers = mtp::readers().map_err(|e| e.to_string())?;
                    let usb = bindery_devices::connected_usb().map_err(|e| e.to_string())?;
                    let automatic = detect_automatic_mount(&usb);
                    let ignored = mtp::ignored_readers().map_err(|e| e.to_string())?;
                    Ok(Update::Mtp(Response::Scan(
                        readers, ignored, usb, automatic,
                    )))
                })
            },
        )));
    if panel.scanned && panel.devices.is_empty() && panel.usb.is_empty() && panel.live.is_none() {
        section_ui = section_ui.child(muted(
            "No USB e-readers found. Make sure your reader is plugged in and unlocked, then scan again.",
            p,
        ));
    }
    for (i, (serial, name)) in panel.ignored.iter().enumerate() {
        let serial = serial.clone();
        section_ui = section_ui.child(button(
            &format!("mtp-restore-{i}"),
            &format!("Stop ignoring {name}"),
            p,
            !s.busy,
            move |s, _| s.ignore_mtp(serial.clone(), false),
        ));
    }
    for (i, device) in panel.usb.iter().enumerate() {
        section_ui = section_ui.child(muted(&device.label, p));
        for (j, driver) in device.candidates.iter().enumerate() {
            let Some(profile) = &driver.profile else {
                continue;
            };
            for (slot, label, storage) in [
                (0, "main storage", bindery_devices::folder::Storage::Main),
                (1, "card A", bindery_devices::folder::Storage::CardA),
                (2, "card B", bindery_devices::folder::Storage::CardB),
            ] {
                if (profile.kobo() || profile.config == "PRST1") && slot == 2 {
                    continue;
                }
                let model = super::Mounted {
                    name: profile.gui_name.clone(),
                    profile: Box::new(profile.clone()),
                    storage,
                };
                for (n, path) in device.mounts.iter().enumerate() {
                    if device
                        .slots
                        .get(n)
                        .copied()
                        .flatten()
                        .is_some_and(|slot| slot != storage)
                    {
                        continue;
                    }
                    let full_path = path.display().to_string();
                    let volume_name = path
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .filter(|f| !f.is_empty())
                        .unwrap_or_else(|| full_path.clone());
                    let path = path.clone();
                    let model = model.clone();
                    let mut drive_row = row().w_full().center_y().gap(8.).child(
                        col()
                            .grow(1.)
                            .min_w(0.)
                            .gap(2.)
                            .help(full_path.clone())
                            .child(title_sm(&profile.gui_name, p).truncate())
                            .child(muted(&volume_name, p).truncate()),
                    );
                    if slot != 0 {
                        drive_row = drive_row.child(badge(label, BadgeTone::Subtle, p));
                    }
                    drive_row = drive_row.child(
                        tonal_button(
                            &format!("found-mount-{i}-{j}-{slot}-{n}"),
                            "Open",
                            p,
                            !s.busy,
                            move |s, tx| s.choose_storage(path.clone(), Some(model.clone()), tx),
                        )
                        .help(full_path),
                    );
                    section_ui = section_ui.child(drive_row);
                }
                section_ui = section_ui.child(button(
                    &format!("mount-{i}-{j}-{slot}"),
                    &format!("Choose {label} for {}", profile.gui_name),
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
    let mut conn_actions = row().gap(6.).flex_wrap().child(danger_button(
        "mtp-disconnect",
        "Disconnect reader",
        p,
        !s.busy,
        false,
        |s, _| {
            s.devices.mtp.live = None;
            s.devices.mtp.rename = None;
            s.sync_on_device_filter();
        },
    ));
    if let Some(serial) = browser.device.serial_number() {
        let serial = serial.to_owned();
        conn_actions = conn_actions.child(button(
            "mtp-ignore",
            "Disconnect and ignore",
            p,
            !s.busy,
            move |s, _| s.ignore_mtp(serial.clone(), true),
        ));
    }
    section_ui = section_ui.child(conn_actions);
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
    section_ui = section_ui.child(
        row().w_full().min_w(0.).child(
            muted(path.clone(), p)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .help(path),
        ),
    );
    if let Some(name) = browser.device.storage_name(volume.id) {
        section_ui = section_ui.child(muted(format!("Storage name: {name}"), p));
        if let Some(edit) = &panel.rename {
            let kit = crate::theme::kit_ref(p);
            section_ui = section_ui.child(
                row()
                    .key("mtp-storage-edit-row")
                    .w_full()
                    .flex_wrap()
                    .gap(6.)
                    .items_end()
                    .child(
                        rune_kit::Field::new()
                            .label("Storage name")
                            .control(text_field(
                                edit,
                                "mtp-storage-name",
                                "Storage name",
                                "Storage name…",
                                p,
                                !s.busy,
                                |s: &mut State| {
                                    s.devices.mtp.rename.as_mut().unwrap_or(&mut s.scratch_edit)
                                },
                            ))
                            .build(kit)
                            .w(200.),
                    )
                    .child(button("mtp-cancel-name", "Cancel", p, !s.busy, |s, _| {
                        s.devices.mtp.rename = None
                    }))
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
                                next.reload_with_notice(Some(format!(
                                    "Renamed storage to “{}”.",
                                    name.trim()
                                )))
                            })
                        },
                    )),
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
            "Reader view",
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
                    next.reload_with_notice(Some("Reader book catalogue refreshed.".into()))
                })
            },
        ));
    }
    section_ui = section_ui.child(nav_bar);

    if volume.writable
        && let Some(book) = s.book()
    {
        let dest_label = if browser.device.is_kindle() {
            "Send to Kindle"
        } else {
            "Send to reader"
        };
        section_ui = section_ui
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(6.)
                    .child(field_label("Selected book:", p))
                    .child(
                        muted(&book.title, p)
                            .min_w(0.)
                            .truncate()
                            .grow(1.)
                            .help(&book.title),
                    ),
            )
            .child(filled_button(
                "mtp-send",
                dest_label,
                p,
                !s.busy && !book.formats.is_empty(),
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
            !s.busy && s.book().is_some_and(|b| !b.formats.is_empty()),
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
                let title = s.book().map(|b| b.title.clone()).unwrap_or_default();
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
                        let notice = if title.trim().is_empty() {
                            "Sent book to folder.".into()
                        } else {
                            format!("Sent “{title}” to folder.")
                        };
                        browser.reload_with_notice(Some(notice))
                    },
                );
            },
        ));
    }

    if let Some(sel_idx) = browser.selected
        && let Some(entry) = browser.entries.get(sel_idx)
        && !entry.folder
    {
        let id = entry.id;
        let display_name = browser
            .books
            .get(sel_idx)
            .map(|b| b.title.as_str())
            .unwrap_or(&entry.name);
        let mut actions = row()
            .key("mtp-selection-actions")
            .gap(6.)
            .flex_wrap()
            .child(button(
                &format!("mtp-save-{id}"),
                "Save copy…",
                p,
                !s.busy,
                move |s, tx| s.download_mtp(sel_idx, tx, false),
            ))
            .child(tonal_button(
                &format!("mtp-import-{id}"),
                "Add to library",
                p,
                !s.busy && s.library.is_some(),
                move |s, tx| s.download_mtp(sel_idx, tx, true),
            ));
        if volume.writable && browser.pending_remove != Some(id) {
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
        section_ui = section_ui.child(actions);
        if volume.writable && browser.pending_remove == Some(id) {
            section_ui = section_ui.child(
                col()
                    .key("mtp-confirm-remove-box")
                    .gap(6.)
                    .child(muted(format!("Remove “{display_name}” from reader?"), p))
                    .child(
                        row()
                            .gap(6.)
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
                            ))
                            .child(danger_button(
                                &format!("mtp-confirm-{id}"),
                                "Remove",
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
                                    let removed_label = browser
                                        .books
                                        .iter()
                                        .find(|b| b.entry.id == entry.id)
                                        .map(|b| b.title.clone())
                                        .unwrap_or_else(|| entry.name.clone());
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
                                        browser.reload_with_notice(Some(format!(
                                            "Removed “{removed_label}” from reader."
                                        )))
                                    });
                                },
                            )),
                    ),
            );
        }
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
            let (title, detail) = if let Some(book) = browser.books.get(index) {
                (book.title.as_str(), book.authors.join(" & "))
            } else {
                (entry.name.as_str(), String::new())
            };
            let selected = browser.selected == Some(index);
            let mut row_el = rune_kit::SidebarRow::new(title).selected(selected);
            if !detail.is_empty() {
                row_el = row_el.subtitle(detail);
            }
            section_ui = section_ui.child(
                row_el
                    .on_select(move |s: &mut State, _| {
                        if !s.busy
                            && let Some(b) = s.devices.mtp.live.as_mut()
                        {
                            b.selected = Some(index);
                            b.pending_remove = None;
                        }
                    })
                    .build(kit)
                    .key(format!("mtp-entry-{id}")),
            );
        }
    }
    if browser.entries.is_empty() {
        section_ui = section_ui.child(muted("No books or files found in this location.", p));
    }
    section_ui
}
