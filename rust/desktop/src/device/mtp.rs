use crate::{
    State, Update,
    theme::{
        BadgeTone, badge, button, card, danger_button, filled_button, heading, muted,
        segmented_control, title_sm, tonal_button,
    },
    theme::{Palette, StatusLevel},
};
use bindery_devices::mtp::{self, CatalogueBook, Entry, Reader, ReaderInfo, Volume};
use rune::{El, TextEdit, Tx, col, row};

#[cfg(test)]
struct TestSend {
    volumes: Vec<Volume>,
    current: Volume,
    is_kindle: bool,
    has_path: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    devices: Vec<ReaderInfo>,
    ignored: Vec<(String, String)>,
    usb: Vec<bindery_devices::UsbReader>,
    live: Option<Browser>,
    rename: Option<TextEdit>,
    scanned: bool,
    generation: u64,
    #[cfg(test)]
    test_send: Option<TestSend>,
}
impl Panel {
    pub(super) fn is_connected(&self) -> bool {
        self.live.is_some()
    }
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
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
        self.live.as_ref().map_or(&[], |b| b.all_books.as_slice())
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
    all_books: Vec<CatalogueBook>,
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
    Page(Browser, Option<(String, StatusLevel)>),
    Ignored(Vec<(String, String)>, bool),
}

impl Response {
    pub(super) fn prepend_warning(&mut self, warning: &str) {
        if let Self::Page(_, notice) = self {
            let next = match notice.take() {
                Some((msg, _)) => super::convert::prepend_warning(warning, &msg),
                None => warning.to_owned(),
            };
            *notice = Some((next, StatusLevel::Error));
        }
    }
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
        self.reload_with_status(None)
    }
    fn reload_with_status(
        mut self,
        status: Option<(String, StatusLevel)>,
    ) -> Result<Update, String> {
        self.selected = None;
        self.pending_remove = None;
        self.entries = match &self.volume {
            Some(v) if self.catalogue => {
                self.books = self.device.catalogue(v.id).map_err(|e| e.to_string())?;
                self.books.iter().map(|b| b.entry.clone()).collect()
            }
            Some(v) => {
                // If removing the last book in a template-created subfolder pruned that
                // folder, step back up until a surviving parent (or storage root) lists.
                let entries = loop {
                    match self.device.list(v.id, self.parent()) {
                        Ok(entries) => break entries,
                        Err(_) if !self.path.is_empty() => {
                            self.path.pop();
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                };
                // Read only the in-memory cached catalogue so Folders view never
                // triggers a recursive crawl on uncached or read-only volumes.
                self.books = self.device.cached_catalogue(v.id);
                entries
            }
            None => {
                self.books.clear();
                vec![]
            }
        };
        self.all_books = collect_cached_books(&self.volumes, |id| self.device.cached_catalogue(id));
        Ok(Update::Mtp(Response::Page(self, status)))
    }
}

fn collect_cached_books(
    volumes: &[Volume],
    mut cached_for_volume: impl FnMut(u64) -> Vec<CatalogueBook>,
) -> Vec<CatalogueBook> {
    let mut all = Vec::new();
    for volume in volumes {
        all.extend(cached_for_volume(volume.id));
    }
    all
}

fn complete_mtp_remove<T>(
    remove_result: Result<(), String>,
    removed_label: &str,
    reload: impl FnOnce((String, StatusLevel)) -> Result<T, String>,
) -> Result<T, String> {
    match remove_result {
        Ok(()) => reload((
            format!("Removed “{removed_label}” from reader."),
            StatusLevel::Success,
        )),
        Err(err) => reload((err.clone(), StatusLevel::Error)).or(Err(err)),
    }
}

impl State {
    pub(crate) fn apply_mtp(&mut self, r: Response) {
        match r {
            Response::Scan(devices, ignored, usb, automatic) => {
                self.devices.mtp.devices = devices;
                self.devices.mtp.ignored = ignored;
                self.devices.mtp.usb = usb;
                self.devices.mtp.scanned = true;
                if self.devices.mtp.live.is_none() {
                    self.devices.mtp.rename = None;
                }
                self.sync_on_device_filter();
                if self.devices.mtp.devices.is_empty()
                    && self.devices.mtp.usb.is_empty()
                    && self.devices.mtp.live.is_none()
                {
                    self.set_info(
                        "No USB e-readers found. Make sure your reader is plugged in and unlocked, then scan again.",
                    );
                } else {
                    self.clear_message();
                }
                if self.devices.folder.is_none()
                    && let Some((path, model)) = automatic
                {
                    self.read_mounted(path, Some(model));
                }
            }
            Response::Ignored(ignored, disconnected) => {
                self.devices.mtp.ignored = ignored;
                if disconnected {
                    self.devices.mtp.bump_generation();
                    self.devices.mtp.devices.clear();
                    self.devices.mtp.live = None;
                    self.devices.mtp.rename = None;
                    self.devices.mtp.scanned = false;
                    self.sync_on_device_filter();
                    self.set_info("Reader disconnected and ignored.");
                } else {
                    self.set_info("Reader restored. Scan again to connect.");
                }
            }
            Response::Page(browser, notice) => {
                self.devices.mtp.bump_generation();
                self.devices.mtp.rename = None;
                self.devices.mtp.live = Some(browser);
                self.sync_on_device_filter();
                if let Some((msg, level)) = notice {
                    self.set_status(msg, level);
                } else {
                    self.clear_message();
                }
            }
        }
    }
    pub(super) fn send_mtp_default(&mut self) {
        if let Some(id) = self.selected {
            self.send_mtp_books(vec![id], false, true);
        }
    }
    fn send_mtp_books(&mut self, ids: Vec<i64>, to_current_folder: bool, single_selected: bool) {
        let (Some(mut browser), Some(root)) = (self.devices.mtp.live.clone(), self.root()) else {
            return;
        };
        if ids.is_empty() {
            return;
        }
        let target_volume = if to_current_folder {
            browser.volume.clone().filter(|v| v.writable)
        } else {
            browser
                .volume
                .as_ref()
                .filter(|v| v.writable)
                .or_else(|| browser.volumes.iter().find(|v| v.writable))
                .cloned()
        };
        let Some(target_volume) = target_volume else {
            self.set_error("No writable storage volume is available on this reader.");
            return;
        };
        let volume_id = target_volume.id;
        let formats_device = browser.device.clone();
        let send_targets = self.book_send_targets(&ids);
        let is_kindle = browser.device.is_kindle();
        let dest = if to_current_folder {
            "selected folder"
        } else if is_kindle {
            "Kindle"
        } else {
            "reader"
        };
        let label = match (single_selected, to_current_folder, is_kindle) {
            (true, true, _) => "Sending book to selected folder…",
            (true, false, true) => "Sending book to Kindle…",
            (true, false, false) => "Sending book to reader…",
            (false, true, _) => "Sending selected books to selected folder…",
            (false, false, true) => "Sending selected books to Kindle…",
            (false, false, false) => "Sending selected books to reader…",
        };
        let task = move || {
            let status = if single_selected {
                let (id, title) = &send_targets[0];
                let book = browser
                    .device
                    .library_book(&root, *id)
                    .map_err(|e| e.to_string())?;
                if to_current_folder {
                    browser
                        .device
                        .send(volume_id, browser.parent(), &book)
                        .map_err(|e| e.to_string())?;
                } else {
                    browser
                        .device
                        .send_default(volume_id, &book)
                        .map_err(|e| e.to_string())?;
                }
                let notice = if title.trim().is_empty() {
                    format!("Sent book to {dest}.")
                } else {
                    format!("Sent “{title}” to {dest}.")
                };
                (notice, StatusLevel::Success)
            } else {
                super::send_books(&send_targets, dest, |id| {
                    let book = browser.device.library_book(&root, id)?;
                    if to_current_folder {
                        browser.device.send(volume_id, browser.parent(), &book)
                    } else {
                        browser.device.send_default(volume_id, &book)
                    }
                })
            };
            if !to_current_folder && browser.volume.as_ref().map(|v| v.id) != Some(volume_id) {
                browser.volume = Some(target_volume);
                browser.path.clear();
            }
            browser.reload_with_status(Some(status))
        };
        if single_selected {
            self.device_send(
                move || formats_device.formats(),
                super::convert::SendTarget::Mtp,
                label,
                task,
            );
        } else {
            self.device_send_batch(
                &ids,
                move || formats_device.formats(),
                super::convert::SendTarget::Mtp,
                label,
                task,
            );
        }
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
                .connect_catalogue_for_library(uuid.as_deref(), library.as_deref())
                .err()
                .map(|e| format!("Reader catalogue: {e}"));
            let volumes = device.volumes().map_err(|e| e.to_string())?;
            let all_books = collect_cached_books(&volumes, |id| device.cached_catalogue(id));
            Ok(Update::Mtp(Response::Page(
                Browser {
                    device,
                    volumes,
                    volume: None,
                    path: vec![],
                    entries: vec![],
                    catalogue: catalogue_warning.is_none(),
                    books: vec![],
                    all_books,
                    catalogue_warning,
                    selected: None,
                    pending_remove: None,
                },
                None,
            )))
        })
    }
    fn update_mtp_metadata(&mut self) {
        let (Some(browser), Some(root), Some(library)) = (
            self.devices.mtp.live.clone(),
            self.root(),
            self.library.as_ref(),
        ) else {
            return;
        };
        if !browser.volumes.iter().any(|v| v.writable) {
            self.set_error("No writable storage volume is available on this reader.");
            return;
        }
        let book_ids: Vec<i64> = library.books.iter().map(|b| b.id).collect();
        self.run("Syncing metadata to reader…", move || {
            let updated = sync_writable_volumes(&browser.volumes, |volume_id| {
                browser
                    .device
                    .update_metadata(volume_id, &root, &book_ids)
                    .map_err(|e| e.to_string())
            })?;
            let notice = if updated > 0 {
                (
                    format!(
                        "Synced metadata for {} on reader.",
                        crate::theme::plural(updated, "book", "books")
                    ),
                    StatusLevel::Success,
                )
            } else {
                (
                    "Reader metadata is already up to date.".into(),
                    StatusLevel::Info,
                )
            };
            browser.reload_with_status(Some(notice))
        });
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
            .catalogue
            .then(|| browser.books.get(index))
            .flatten()
            .map(|b| b.filename.as_str())
            .unwrap_or(&entry.name);
        let name = super::safe_remote_filename(filename);
        let reader = browser.device.clone();
        let expected_gen = self.devices.mtp.generation();
        self.receive_device_book(
            tx,
            import,
            super::ReceiveBookSpec {
                file_name: name,
                dialog_title: "Save book from reader",
                import_label: "Adding book to library…",
                save_label: "Saving book from reader…",
                import_success: format!("Added “{}”.", entry.name),
            },
            move |s| s.devices.mtp.is_connected() && s.devices.mtp.generation() == expected_gen,
            move |dest| {
                if import {
                    reader
                        .stage_import(volume, &entry, dest)
                        .map_err(|e| e.to_string())
                } else {
                    reader
                        .download(volume, &entry, dest)
                        .map_err(|e| e.to_string())?;
                    Ok(dest.to_path_buf())
                }
            },
        );
    }
}

fn sync_writable_volumes<F>(volumes: &[Volume], mut update: F) -> Result<usize, String>
where
    F: FnMut(u64) -> Result<usize, String>,
{
    let mut total = 0usize;
    for volume in volumes.iter().filter(|v| v.writable) {
        total += update(volume.id)?;
    }
    Ok(total)
}

fn mtp_usb_mount_rows(
    s: &State,
    i: usize,
    device: &bindery_devices::UsbReader,
    p: Palette,
) -> Vec<El> {
    let mut rows = vec![muted(&device.label, p).key(format!("mtp-usb-label-{i}"))];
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
                let mut drive_row = row()
                    .key(format!("found-mount-row-{i}-{j}-{slot}-{n}"))
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(
                        col()
                            .key("info")
                            .grow(1.)
                            .min_w(0.)
                            .gap(2.)
                            .help(full_path.clone())
                            .child(title_sm(&profile.gui_name, p).truncate())
                            .child(muted(&volume_name, p).truncate()),
                    );
                if slot != 0 {
                    drive_row =
                        drive_row.child(badge(label, BadgeTone::Subtle, p).key("slot-badge"));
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
                rows.push(drive_row);
            }
            rows.push(row().key(format!("mount-row-{i}-{j}-{slot}")).child(button(
                &format!("mount-{i}-{j}-{slot}"),
                &format!("Choose {label} for {}", profile.gui_name),
                p,
                !s.busy,
                move |_, tx| State::open_mounted(Some(model.clone()), tx),
            )));
        }
    }
    rows
}

fn mtp_discovery_items(s: &State, panel: &Panel, p: Palette) -> Vec<El> {
    let mut items = Vec::new();
    if panel.scanned && panel.devices.is_empty() && panel.usb.is_empty() && panel.live.is_none() {
        items.push(
            muted(
                "No USB e-readers found. Make sure your reader is plugged in and unlocked, then scan again.",
                p,
            )
            .key("mtp-empty-scan"),
        );
    }
    for (i, (serial, name)) in panel.ignored.iter().enumerate() {
        let serial = serial.clone();
        items.push(row().key(format!("mtp-ignored-row-{i}")).child(button(
            &format!("mtp-restore-{i}"),
            &format!("Stop ignoring {name}"),
            p,
            !s.busy,
            move |s, _| s.ignore_mtp(serial.clone(), false),
        )));
    }
    for (i, device) in panel.usb.iter().enumerate() {
        items.extend(mtp_usb_mount_rows(s, i, device, p));
    }
    for device in &panel.devices {
        let id = device.location;
        items.push(
            row()
                .key(format!("mtp-reader-row-{id}"))
                .child(filled_button(
                    &format!("mtp-reader-{id}"),
                    &format!("Connect to {}", device.label),
                    p,
                    !s.busy,
                    move |s, _| s.open_mtp(id),
                )),
        );
    }
    items
}

fn mtp_connection_header(s: &State, browser: &Browser, p: Palette) -> Vec<El> {
    let mut items = Vec::new();
    if let Some(warning) = &browser.catalogue_warning {
        items.push(crate::theme::reader_warning(warning, p).key("mtp-catalogue-warning"));
    }
    if let Some(warning) = &browser.device.cover_warning {
        items.push(crate::theme::reader_warning(warning, p).key("mtp-cover-warning"));
    }
    let mut conn_actions = row().key("mtp-conn-actions").gap(8.).flex_wrap();
    if browser.volumes.iter().any(|v| v.writable) {
        conn_actions = conn_actions.child(tonal_button(
            "mtp-update-metadata",
            "Sync metadata to reader",
            p,
            !s.busy && s.library.is_some(),
            |s, _| s.update_mtp_metadata(),
        ));
    }
    conn_actions = conn_actions.child(button(
        "mtp-disconnect",
        "Disconnect reader",
        p,
        !s.busy,
        |s, _| {
            s.devices.mtp.bump_generation();
            s.devices.mtp.live = None;
            s.devices.mtp.rename = None;
            s.sync_on_device_filter();
        },
    ));
    if let Some(serial) = browser.device.serial_number() {
        let serial = serial.to_owned();
        conn_actions = conn_actions.child(danger_button(
            "mtp-ignore",
            "Disconnect and ignore",
            p,
            !s.busy,
            false,
            move |s, _| s.ignore_mtp(serial.clone(), true),
        ));
    }
    items.push(conn_actions);
    items
}

fn mtp_volume_picker(s: &State, browser: &Browser, p: Palette) -> El {
    if browser.volumes.is_empty() {
        return muted(
            "No storage volumes detected. Unlock your reader and allow file transfer (MTP).",
            p,
        )
        .key("mtp-no-volumes");
    }
    let mut vol_row = row().key("mtp-volumes-row").w_full().gap(8.).flex_wrap();
    for volume in &browser.volumes {
        let mut next = browser.clone();
        next.volume = Some(volume.clone());
        vol_row = vol_row.child(tonal_button(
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
    vol_row
}

fn mtp_storage_header(
    s: &State,
    panel: &Panel,
    browser: &Browser,
    volume: &Volume,
    p: Palette,
) -> Vec<El> {
    let path = std::iter::once(volume.label.as_str())
        .chain(browser.path.iter().map(|(_, s)| s.as_str()))
        .collect::<Vec<_>>()
        .join(" / ");
    let mut items = vec![
        row().key("mtp-path-row").w_full().min_w(0.).child(
            muted(path.clone(), p)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .help(path),
        ),
    ];
    if let Some(name) = browser.device.storage_name(volume.id) {
        items.push(muted(format!("Storage name: {name}"), p).key("mtp-storage-name-label"));
        if let Some(edit) = &panel.rename {
            items.push(super::storage_rename_row(
                super::StorageRenameSpec {
                    row_key: "mtp-storage-edit-row",
                    input_key: "mtp-storage-name",
                    cancel_key: "mtp-cancel-name",
                    save_key: "mtp-save-name",
                    label: "Storage name",
                    placeholder: "Storage name…",
                    edit,
                    busy: s.busy,
                    p,
                },
                |s: &mut State| s.devices.mtp.rename.as_mut().unwrap_or(&mut s.scratch_edit),
                |s, _| s.devices.mtp.rename = None,
                |s, _| {
                    let (Some(next), Some(edit)) =
                        (s.devices.mtp.live.clone(), s.devices.mtp.rename.as_ref())
                    else {
                        return;
                    };
                    let Some(id) = next.volume.as_ref().map(|v| v.id) else {
                        return;
                    };
                    let name = edit.text.trim().to_owned();
                    if name.is_empty() {
                        return;
                    }
                    s.run("Saving reader storage name…", move || {
                        next.device
                            .rename_storage(id, &name)
                            .map_err(|e| e.to_string())?;
                        next.reload_with_status(Some((
                            format!("Renamed storage to “{name}”."),
                            StatusLevel::Success,
                        )))
                    })
                },
            ));
        } else if volume.writable {
            items.push(row().key("mtp-rename-row").child(button(
                "mtp-rename",
                "Rename storage",
                p,
                !s.busy,
                move |s, _| s.devices.mtp.rename = Some(TextEdit::new(name.clone())),
            )));
        }
    }
    items
}

fn mtp_nav_bar(busy: bool, catalogue: bool, p: Palette) -> El {
    let mut nav_bar = row()
        .key("mtp-nav-bar")
        .gap(8.)
        .center_y()
        .flex_wrap()
        .child(segmented_control(
            "mtp-view",
            "Reader view",
            &["Book catalogue", "Folders"],
            usize::from(!catalogue),
            p,
            !busy,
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
        .child(button("mtp-parent", "Up", p, !busy, |s, _| {
            let Some(mut next) = s.devices.mtp.live.clone() else {
                return;
            };
            if next.path.pop().is_none() {
                next.volume = None;
            }
            s.run("Reading storage…", move || next.reload());
        }));
    if catalogue {
        nav_bar = nav_bar.child(button(
            "mtp-refresh",
            "Refresh book catalogue",
            p,
            !busy,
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
                    next.reload_with_status(Some((
                        "Reader book catalogue refreshed.".into(),
                        StatusLevel::Success,
                    )))
                })
            },
        ));
    }
    nav_bar
}

fn mtp_selection_controls(s: &State, browser: &Browser, volume: &Volume, p: Palette) -> Vec<El> {
    let Some(sel_idx) = browser.selected else {
        return Vec::new();
    };
    let Some(entry) = browser.entries.get(sel_idx).filter(|e| !e.folder) else {
        return Vec::new();
    };
    let id = entry.id;
    let display_name = browser
        .catalogue
        .then(|| browser.books.get(sel_idx))
        .flatten()
        .map(|b| b.title.as_str())
        .unwrap_or(&entry.name);
    let mut actions = row()
        .key("mtp-selection-actions")
        .gap(8.)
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
    let mut items = vec![actions];
    if volume.writable && browser.pending_remove == Some(id) {
        items.push(confirm_remove_box(id, display_name, s.busy, p));
    }
    items
}

fn mtp_entries_list(browser: &Browser, p: Palette) -> Vec<El> {
    let kit = crate::theme::kit_ref(p);
    let mut items = Vec::new();
    for (index, entry) in browser.entries.iter().enumerate() {
        let id = entry.id;
        let name = entry.name.clone();
        if entry.folder {
            items.push(
                rune_kit::SidebarRow::new(format!("{name} /"))
                    .on_select(move |s: &mut State, _| {
                        if !s.busy
                            && let Some(mut next) = s.devices.mtp.live.clone()
                        {
                            next.path.push((id, name.clone()));
                            s.run("Reading folder…", move || next.reload());
                        }
                    })
                    .build(kit)
                    .key(format!("mtp-dir-{id}")),
            );
        } else {
            let (title, detail) = if let Some(book) = browser
                .catalogue
                .then(|| browser.books.get(index))
                .flatten()
            {
                (book.title.as_str(), book.authors.join(" & "))
            } else {
                (entry.name.as_str(), String::new())
            };
            let selected = browser.selected == Some(index);
            let mut row_el = rune_kit::SidebarRow::new(title).selected(selected);
            if !detail.is_empty() {
                row_el = row_el.subtitle(detail);
            }
            items.push(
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
        items.push(muted("No books or files found in this location.", p).key("mtp-entries-empty"));
    }
    items
}

pub(super) fn view(s: &State, p: Palette) -> El {
    let panel = &s.devices.mtp;
    let mut section_ui = card(p)
        .key("device-card-mtp")
        .child(heading("USB e-readers", 18., p))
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
    for child in mtp_discovery_items(s, panel, p) {
        section_ui = section_ui.child(child);
    }
    let Some(browser) = &panel.live else {
        #[cfg(test)]
        if let Some(t) = &panel.test_send {
            for child in mtp_send_section(s, &t.volumes, &t.current, t.is_kindle, t.has_path, p) {
                section_ui = section_ui.child(child);
            }
        }
        return section_ui;
    };
    for child in mtp_connection_header(s, browser, p) {
        section_ui = section_ui.child(child);
    }
    let Some(volume) = &browser.volume else {
        return section_ui.child(mtp_volume_picker(s, browser, p));
    };
    for child in mtp_storage_header(s, panel, browser, volume, p) {
        section_ui = section_ui.child(child);
    }
    section_ui = section_ui.child(mtp_nav_bar(s.busy, browser.catalogue, p));
    for child in mtp_send_section(
        s,
        &browser.volumes,
        volume,
        browser.device.is_kindle(),
        !browser.path.is_empty(),
        p,
    ) {
        section_ui = section_ui.child(child);
    }
    for child in mtp_selection_controls(s, browser, volume, p) {
        section_ui = section_ui.child(child);
    }
    for child in mtp_entries_list(browser, p) {
        section_ui = section_ui.child(child);
    }
    section_ui
}

fn confirm_remove_box(id: u64, display_name: &str, busy: bool, p: Palette) -> El {
    crate::theme::confirmation(
        format!("Remove “{display_name}” from reader?"),
        button(&format!("mtp-keep-{id}"), "Cancel", p, !busy, |s, _| {
            if let Some(b) = s.devices.mtp.live.as_mut() {
                b.pending_remove = None;
            }
        }),
        danger_button(
            &format!("mtp-confirm-{id}"),
            "Remove",
            p,
            !busy,
            true,
            move |s, _| {
                let Some(browser) = s.devices.mtp.live.clone() else {
                    return;
                };
                let Some(entry) = browser.entries.iter().find(|e| e.id == id).cloned() else {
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
                    let remove_result = browser
                        .device
                        .remove(volume, folders, &entry)
                        .map_err(|e| e.to_string());
                    complete_mtp_remove(remove_result, &removed_label, |status| {
                        browser.reload_with_status(Some(status))
                    })
                });
            },
        ),
        p,
    )
    .key("mtp-confirm-remove-box")
}

fn mtp_send_section(
    s: &State,
    volumes: &[Volume],
    volume: &Volume,
    is_kindle: bool,
    has_path: bool,
    p: Palette,
) -> Vec<El> {
    let any_writable = volume.writable || volumes.iter().any(|v| v.writable);
    let can_send_folder = volume.writable && !is_kindle && has_path;
    if !any_writable || (s.book().is_none() && s.selected_books.len() < 2) {
        return Vec::new();
    }
    let dest_label = if is_kindle {
        "Send to Kindle"
    } else {
        "Send to reader"
    };
    let mut children = Vec::new();
    let mut send_row = row().key("mtp-send-row").w_full().gap(8.).flex_wrap();
    if let Some(book) = s.book() {
        children.push(super::selected_book_row(&book.title, p).key("mtp-selected-book"));
        send_row = send_row.child(filled_button(
            "mtp-send",
            dest_label,
            p,
            !s.busy && !book.formats.is_empty(),
            |s, _| s.send_mtp_default(),
        ));
        if can_send_folder {
            send_row = send_row.child(tonal_button(
                "mtp-send-folder",
                "Send to this folder",
                p,
                !s.busy && !book.formats.is_empty(),
                |s, _| {
                    if let Some(id) = s.selected {
                        s.send_mtp_books(vec![id], true, true);
                    }
                },
            ));
        }
    }
    if s.selected_books.len() >= 2 {
        send_row = send_row.child(tonal_button(
            "mtp-send-selected",
            &format!("Send {} selected books", s.selected_books.len()),
            p,
            !s.busy && s.any_selected_book_has_formats(),
            |s, _| {
                let ids = s.selected_book_ids();
                s.send_mtp_books(ids, false, false);
            },
        ));
        if can_send_folder {
            send_row = send_row.child(tonal_button(
                "mtp-send-selected-folder",
                &format!("Send {} selected to folder", s.selected_books.len()),
                p,
                !s.busy && s.any_selected_book_has_formats(),
                |s, _| {
                    let ids = s.selected_book_ids();
                    s.send_mtp_books(ids, true, false);
                },
            ));
        }
    }
    children.push(send_row);
    children
}

#[cfg(test)]
#[test]
fn read_only_volume_shows_default_send_when_sibling_volume_is_writable() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("Lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let f1 = dir.path().join("a.txt");
    let f2 = dir.path().join("b.txt");
    std::fs::write(&f1, "a").unwrap();
    std::fs::write(&f2, "b").unwrap();
    let id1 = bindery_catalogue::import_file(&lib_path, &f1).unwrap().0;
    let id2 = bindery_catalogue::import_file(&lib_path, &f2).unwrap().0;

    let ro = Volume {
        id: 1,
        label: "System ROM".into(),
        writable: false,
    };
    let rw = Volume {
        id: 2,
        label: "Internal Storage".into(),
        writable: true,
    };

    let render = |volumes: Vec<Volume>, current: Volume, is_kindle: bool, has_path: bool| {
        let mut state = State::default();
        state.set_library(crate::Library::open(&lib_path).unwrap());
        state.select(Some(id1));
        state.selected_books.insert(id1);
        state.selected_books.insert(id2);
        state.devices.visible = true;
        state.devices.mtp.test_send = Some(TestSend {
            volumes,
            current,
            is_kindle,
            has_path,
        });
        let mut rt = crate::tests::test_runtime_with(state, (1280., 1200.));
        rt.frame(1. / 60.);
        rt
    };

    // 1. Read-only current volume with writable sibling volume shows default send controls
    //    but hides folder-targeted buttons even inside a subfolder.
    let rt = render(vec![ro.clone(), rw.clone()], ro.clone(), false, true);
    assert!(rt.find("mtp-send").is_some());
    assert!(rt.find("mtp-send-selected").is_some());
    assert!(rt.find("mtp-send-folder").is_none());
    assert!(rt.find("mtp-send-selected-folder").is_none());

    // 2. Writable current volume inside a subfolder (non-Kindle) shows all 4 buttons.
    let rt = render(vec![ro.clone(), rw.clone()], rw.clone(), false, true);
    assert!(rt.find("mtp-send").is_some());
    assert!(rt.find("mtp-send-selected").is_some());
    assert!(rt.find("mtp-send-folder").is_some());
    assert!(rt.find("mtp-send-selected-folder").is_some());

    // 3. Kindle suppresses folder-targeted buttons even on a writable volume.
    let rt = render(vec![rw.clone()], rw, true, true);
    assert!(rt.find("mtp-send").is_some());
    assert!(rt.find("mtp-send-selected").is_some());
    assert!(rt.find("mtp-send-folder").is_none());
    assert!(rt.find("mtp-send-selected-folder").is_none());

    // 4. All read-only volumes hide the entire send section.
    let rt = render(vec![ro.clone()], ro, false, true);
    assert!(rt.find("mtp-send").is_none());
    assert!(rt.find("mtp-send-selected").is_none());
}

#[cfg(test)]
#[test]
fn sync_writable_volumes_updates_all_writable_volumes_and_sums_counts() {
    let volumes = vec![
        Volume {
            id: 10,
            label: "System ROM".into(),
            writable: false,
        },
        Volume {
            id: 20,
            label: "Internal Storage".into(),
            writable: true,
        },
        Volume {
            id: 30,
            label: "SD Card".into(),
            writable: true,
        },
    ];
    let mut visited = Vec::new();
    let total = sync_writable_volumes(&volumes, |id| {
        visited.push(id);
        Ok(match id {
            20 => 2,
            30 => 3,
            _ => 0,
        })
    })
    .unwrap();
    assert_eq!(visited, vec![20, 30]);
    assert_eq!(total, 5);

    let err = sync_writable_volumes(&volumes, |id| {
        if id == 30 {
            Err("card full".into())
        } else {
            Ok(1)
        }
    });
    assert_eq!(err, Err("card full".to_owned()));
}

#[cfg(test)]
#[test]
fn collect_cached_books_aggregates_all_volumes_regardless_of_open_volume() {
    let volumes = vec![
        Volume {
            id: 1,
            label: "System ROM".into(),
            writable: false,
        },
        Volume {
            id: 2,
            label: "Internal Storage".into(),
            writable: true,
        },
        Volume {
            id: 3,
            label: "SD Card".into(),
            writable: true,
        },
    ];
    let mk_book = |id: u64, title: &str| CatalogueBook {
        entry: Entry {
            id,
            name: format!("{title}.epub"),
            folder: false,
            size: 128,
        },
        folders: vec![],
        filename: format!("{title}.epub"),
        title: title.into(),
        authors: vec!["Author".into()],
        uuid: Some(format!("uuid-{id}")),
        application_id: None,
    };
    let books = collect_cached_books(&volumes, |vid| match vid {
        2 => vec![mk_book(10, "Internal Book")],
        3 => vec![mk_book(20, "Card Book")],
        _ => vec![],
    });
    let titles: Vec<&str> = books.iter().map(|b| b.title.as_str()).collect();
    assert_eq!(titles, vec!["Internal Book", "Card Book"]);
}

#[cfg(test)]
#[test]
fn complete_mtp_remove_reloads_on_error_and_preserves_error_notice() {
    let err_msg = "Book removed. Kindle cover cleanup was incomplete: busy".to_owned();
    let mut reloaded = None;
    let res = complete_mtp_remove(Err(err_msg.clone()), "Dune", |status| {
        reloaded = Some(status.clone());
        Ok(status)
    });
    assert_eq!(res, Ok((err_msg.clone(), StatusLevel::Error)));
    assert_eq!(reloaded, Some((err_msg.clone(), StatusLevel::Error)));

    // If reload itself fails (e.g. device disconnected), the original error is returned.
    let res_disconnect: Result<(), String> =
        complete_mtp_remove(Err(err_msg.clone()), "Dune", |_| Err("disconnected".into()));
    assert_eq!(res_disconnect, Err(err_msg));

    // On Ok(()), reload receives a success status.
    let ok_res = complete_mtp_remove(Ok(()), "Dune", Ok);
    assert_eq!(
        ok_res,
        Ok((
            "Removed “Dune” from reader.".to_owned(),
            StatusLevel::Success
        ))
    );
}
