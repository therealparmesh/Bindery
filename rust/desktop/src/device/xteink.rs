use super::*;
use bindery_devices::xteink::{Book, Entry, Session, Settings, send_formats};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

#[derive(Default)]
struct Activity {
    in_flight: AtomicUsize,
    generation: AtomicU64,
}

struct InFlightGuard(Arc<Activity>);
impl InFlightGuard {
    fn acquire(activity: &Arc<Activity>) -> Self {
        // Increment in_flight before generation (and bump generation before
        // decrementing on drop) with SeqCst so Monitor never misses a brief overlap.
        activity.in_flight.fetch_add(1, Ordering::SeqCst);
        activity.generation.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(activity))
    }
}
impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.generation.fetch_add(1, Ordering::SeqCst);
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Snapshot {
    session: Session,
    books: Vec<Book>,
    dir: String,
    entries: Vec<Entry>,
}
impl Snapshot {
    fn load(session: Session, dir: String) -> io::Result<Self> {
        let books = session.books()?;
        let mut entries = session.reader.files(&dir)?;
        entries.sort_by_cached_key(|e| (!e.folder, e.name.to_lowercase()));
        Ok(Self {
            session,
            books,
            dir,
            entries,
        })
    }
}
// Discovery runs independently of the library job queue so a slow multicast name resolver
// cannot stall GUI or USB work.
enum Presence {
    Found(Box<Snapshot>),
    Away(String),
    Released(String),
}
enum Command {
    Probe,
    Eject(String),
}
struct Monitor {
    commands: Sender<Command>,
    events: Receiver<Presence>,
}
impl Monitor {
    fn start(endpoint: String, wake: Arc<dyn Fn() + Send + Sync>, activity: Arc<Activity>) -> Self {
        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = None::<Session>;
            let mut ejected = None::<String>;
            let mut previous_error = String::new();
            loop {
                let event = if activity.in_flight.load(Ordering::SeqCst) > 0 {
                    // Pause 1s liveness polling while an upload/download/verify transfer
                    // is occupying the X4's single-threaded ESP32 HTTP/SPI-SD bus.
                    None
                } else if let Some(s) = &reader {
                    let epoch = activity.generation.load(Ordering::SeqCst);
                    if let Err(err) = s.reader.check(1) {
                        if activity.in_flight.load(Ordering::SeqCst) > 0
                            || activity.generation.load(Ordering::SeqCst) != epoch
                        {
                            // A transfer overlapped this 1s probe; do not treat
                            // ESP32 HTTP contention as a disconnect.
                            None
                        } else {
                            reader = None;
                            Some(Presence::Away(err.to_string()))
                        }
                    } else {
                        None
                    }
                } else {
                    match Session::open(&endpoint) {
                        Ok(s) if ejected.as_ref() != Some(&s.reader.identity) => {
                            match Snapshot::load(s.clone(), "/".into()) {
                                Ok(snapshot) => {
                                    reader = Some(s);
                                    ejected = None;
                                    previous_error.clear();
                                    Some(Presence::Found(Box::new(snapshot)))
                                }
                                Err(e) => Some(Presence::Away(e.to_string())),
                            }
                        }
                        Ok(_) => None,
                        Err(e) => {
                            if let Some(id) = ejected.take() {
                                previous_error.clear();
                                Some(Presence::Released(id))
                            } else {
                                let msg = e.to_string();
                                if previous_error == msg {
                                    None
                                } else {
                                    previous_error = msg.clone();
                                    Some(Presence::Away(msg))
                                }
                            }
                        }
                    }
                };
                if let Some(e) = event {
                    if output.send(e).is_err() {
                        return;
                    }
                    wake();
                }
                match input.recv_timeout(Duration::from_secs(5)) {
                    Ok(Command::Probe) => {
                        reader = None;
                        ejected = None;
                        previous_error.clear();
                    }
                    Ok(Command::Eject(id)) => {
                        ejected = Some(id);
                        reader = None;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                }
            }
        });
        Self { commands, events }
    }
}
pub(super) struct Panel {
    expanded: bool,
    address: TextEdit,
    directory: TextEdit,
    saved: Settings,
    activity: Arc<Activity>,
    monitor: Option<Monitor>,
    state: Option<Box<Snapshot>>,
    ejected_identity: Option<String>,
    status: String,
    browse: bool,
    selection: Option<usize>,
    confirm: Option<(String, Entry)>,
}
impl Panel {
    pub(super) fn is_connected(&self) -> bool {
        self.state.is_some()
    }
    pub(super) fn connected_label(&self) -> Option<String> {
        self.state
            .as_ref()
            .map(|st| st.session.reader.identity.clone())
    }
    pub(super) fn books(&self) -> &[Book] {
        self.state.as_ref().map_or(&[], |st| st.books.as_slice())
    }
    pub(super) fn dismiss_inline_state(&mut self) -> bool {
        if !self.expanded {
            self.confirm = None;
            return false;
        }
        self.confirm.take().is_some()
    }
    #[cfg(test)]
    pub(super) fn arm_test_confirm(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.confirm = Some((
            "/".into(),
            Entry {
                name: "book.epub".into(),
                folder: false,
                size: Some(128),
            },
        ));
    }
    #[cfg(test)]
    pub(super) fn has_confirm(&self) -> bool {
        self.confirm.is_some()
    }
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            expanded: false,
            address: TextEdit::new(""),
            directory: TextEdit::new("/"),
            saved: Settings::default(),
            activity: Arc::new(Activity::default()),
            monitor: None,
            state: None,
            ejected_identity: None,
            status: String::new(),
            browse: false,
            selection: None,
            confirm: None,
        }
    }
}
pub(crate) struct Response {
    identity: String,
    snapshot: io::Result<Snapshot>,
    message: String,
    level: crate::theme::StatusLevel,
}
impl Response {
    pub(super) fn prepend_warning(&mut self, warning: &str) {
        self.message = super::convert::prepend_warning(warning, &self.message);
        self.level = crate::theme::StatusLevel::Error;
    }
}
impl State {
    pub(super) fn init_xteink(&mut self) {
        let x = &mut self.devices.xteink;
        match Settings::load() {
            Ok(prefs) => {
                x.address = TextEdit::new(&prefs.endpoint);
                x.directory = TextEdit::new(&prefs.directory);
                x.saved = prefs;
            }
            Err(e) => x.status = e.to_string(),
        }
        if let Some(wake) = self.devices.waker.clone() {
            x.monitor = Some(Monitor::start(
                x.saved.endpoint.clone(),
                wake,
                Arc::clone(&x.activity),
            ));
        }
    }
    pub(super) fn poll_xteink(&mut self) -> bool {
        let x = &mut self.devices.xteink;
        let Some(m) = x.monitor.as_ref() else {
            return false;
        };
        let mut change = false;
        for e in m.events.try_iter() {
            match e {
                Presence::Found(v) => {
                    if x.ejected_identity.as_deref() == Some(v.session.reader.identity.as_str()) {
                        continue;
                    }
                    change = true;
                    x.selection = None;
                    x.confirm = None;
                    x.ejected_identity = None;
                    x.state = Some(v);
                    x.status.clear();
                }
                Presence::Away(msg) => {
                    if x.ejected_identity.is_some() {
                        continue;
                    }
                    change = true;
                    x.selection = None;
                    x.confirm = None;
                    x.state = None;
                    x.status = msg;
                }
                Presence::Released(id) => {
                    if x.ejected_identity.as_deref() == Some(id.as_str()) {
                        x.ejected_identity = None;
                    }
                }
            }
        }
        if change {
            self.sync_on_device_filter();
        }
        change
    }
    fn save_xteink(&mut self) {
        let x = &self.devices.xteink;
        let next = Settings {
            endpoint: x.address.text.clone(),
            directory: x.directory.text.clone(),
        };
        self.run("Saving X4 settings…", move || {
            let settings = next.save().map_err(|e| e.to_string())?;
            Ok(Update::XteinkSaved(settings))
        });
    }
    pub(crate) fn apply_xteink_saved(&mut self, settings: Settings) {
        let x = &mut self.devices.xteink;
        let endpoint_changed = x.saved.endpoint != settings.endpoint;
        x.saved = settings;
        x.address = TextEdit::new(&x.saved.endpoint);
        x.directory = TextEdit::new(&x.saved.directory);
        x.ejected_identity = None;
        if endpoint_changed {
            x.state = None;
            x.selection = None;
            x.confirm = None;
            if let Some(wake) = self.devices.waker.clone() {
                x.monitor = Some(Monitor::start(
                    x.saved.endpoint.clone(),
                    wake,
                    Arc::clone(&x.activity),
                ));
                x.status = "Searching for the X4…".into();
            } else {
                x.status.clear();
            }
            self.clear_message();
            self.sync_on_device_filter();
        } else if x.state.is_none() {
            if let Some(m) = &x.monitor {
                let _ = m.commands.send(Command::Probe);
                x.status = "Searching for the X4…".into();
            } else {
                x.status.clear();
            }
            self.clear_message();
        } else {
            x.status.clear();
            self.set_success("Saved X4 settings.");
        }
    }
    fn xteink_work(
        &mut self,
        label: &str,
        directory: Option<String>,
        operation: impl FnOnce(&Session) -> Result<String, String> + Send + 'static,
    ) {
        let Some(st) = self.devices.xteink.state.as_ref() else {
            return;
        };
        let s = st.session.clone();
        let dir = directory.unwrap_or_else(|| st.dir.clone());
        let activity = Arc::clone(&self.devices.xteink.activity);
        self.run(label, move || {
            let _guard = InFlightGuard::acquire(&activity);
            let result = operation(&s);
            let (message, level) = match result {
                Ok(msg) => (msg, crate::theme::StatusLevel::Success),
                Err(msg) => (msg, crate::theme::StatusLevel::Error),
            };
            Ok(Update::Xteink(Response {
                identity: s.reader.identity.clone(),
                snapshot: Snapshot::load(s, dir),
                message,
                level,
            }))
        });
    }
    pub(crate) fn apply_xteink(&mut self, r: Response) {
        let x = &mut self.devices.xteink;
        if x.state
            .as_ref()
            .is_none_or(|s| s.session.reader.identity != r.identity)
        {
            let msg = if r.message.is_empty() {
                "Reader disconnected before the action completed.".into()
            } else {
                format!(
                    "{}. Reader disconnected before the view could refresh.",
                    r.message.trim_end_matches('.')
                )
            };
            self.set_error(msg);
            return;
        }
        x.selection = None;
        x.confirm = None;
        match r.snapshot {
            Ok(s) => {
                x.state = Some(Box::new(s));
                x.status.clear();
                self.set_status(r.message, r.level);
                self.sync_on_device_filter();
            }
            Err(e) => {
                x.status = e.to_string();
                let msg = if r.message.is_empty() {
                    e.to_string()
                } else {
                    format!("{}. Refresh failed: {e}", r.message.trim_end_matches('.'))
                };
                self.set_error(msg);
            }
        }
    }
    pub(super) fn xteink_send(&mut self) {
        if let Some(id) = self.selected {
            self.send_x4(&[id]);
        }
    }
    fn send_x4(&mut self, ids: &[i64]) {
        let (Some(root), Some(st)) = (self.root(), self.devices.xteink.state.as_ref()) else {
            return;
        };
        let session = st.session.clone();
        let browse_dir = st.dir.clone();
        let dir = self.devices.xteink.saved.directory.clone();
        let activity = Arc::clone(&self.devices.xteink.activity);
        let send_targets = self.book_send_targets(ids);
        let send = move || {
            let _guard = InFlightGuard::acquire(&activity);
            let accepted = send_formats();
            let transfer = |id| {
                let book = TransferBook::from_library(&root, id, &accepted)?;
                session.send(&dir, &book)
            };
            let (message, level) = if let [(id, _)] = send_targets.as_slice() {
                match transfer(*id) {
                    Ok(path) => (
                        format!("Sent and verified {path}."),
                        crate::theme::StatusLevel::Success,
                    ),
                    Err(e) => (e.to_string(), crate::theme::StatusLevel::Error),
                }
            } else {
                send_books(&send_targets, "X4", transfer)
            };
            Ok(Update::Xteink(Response {
                identity: session.reader.identity.clone(),
                snapshot: Snapshot::load(session, browse_dir),
                message,
                level,
            }))
        };
        let formats = || Ok(send_formats());
        let target = super::convert::SendTarget::Xteink;
        if ids.len() == 1 {
            self.device_send(formats, target, "Sending book to X4…", send);
        } else if !ids.is_empty() {
            self.device_send_batch(ids, formats, target, "Sending selected books to X4…", send);
        }
    }
    fn xteink_library_match(&mut self) {
        let x = &self.devices.xteink;
        let (Some(book), Some(root)) = (
            x.state
                .as_ref()
                .and_then(|st| x.selection.and_then(|i| st.books.get(i)))
                .cloned(),
            self.root(),
        ) else {
            return;
        };
        self.run("Matching book in library…", move || {
            let matched = book.library_id(&root).map_err(|e| e.to_string())?;
            Ok(Update::XteinkMatch(matched))
        });
    }

    pub(crate) fn apply_xteink_match(&mut self, matched: Option<i64>) {
        let Some(id) = matched else {
            self.set_error("This reader book has no match in the open library.");
            return;
        };
        self.reveal_library_book(id);
    }

    fn xteink_receive(&mut self, tx: &mut Tx, import: bool) {
        let x = &self.devices.xteink;
        let Some(st) = &x.state else { return };
        let Some(b) = x.selection.and_then(|i| st.books.get(i)) else {
            return;
        };
        let session = st.session.clone();
        let expected_id = session.reader.identity.clone();
        let path = b.path.clone();
        let name = super::safe_remote_filename(&path);
        let activity = Arc::clone(&x.activity);
        if import {
            let Some(root) = self.root() else { return };
            self.run("Adding X4 book to library…", move || {
                let _guard = InFlightGuard::acquire(&activity);
                let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let book = tmp.path().join(&name);
                session.download(&path, &book).map_err(|e| e.to_string())?;
                super::import_staged_device_book(&root, &book, format!("Added {name}."))
            });
        } else {
            tx.save_file(
                FileDialogOptions {
                    file_name: Some(name),
                    ..dialog("Save X4 book")
                },
                move |s: &mut State, answer, _| {
                    if s.busy
                        || s.devices.xteink.connected_label().as_deref()
                            != Some(expected_id.as_str())
                    {
                        return;
                    }
                    if let Some(dest) = s.picked(answer) {
                        let remote = path;
                        let reader = session;
                        let library = s.root();
                        s.run("Saving X4 book…", move || {
                            let _guard = InFlightGuard::acquire(&activity);
                            let dest =
                                crate::actions::export_destination(library.as_deref(), &dest)?;
                            reader.download(&remote, &dest).map_err(|e| e.to_string())?;
                            Ok(Update::Notice(
                                format!("Saved {}.", dest.display()),
                                crate::theme::StatusLevel::Success,
                            ))
                        });
                    }
                },
            );
        }
    }
}
pub(super) fn view(s: &State, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let x = &s.devices.xteink;
    let mut section_body = col()
        .w_full()
        .pt(8.)
        .gap(12.)
        .child(muted(
            "Open PC Transfer on the X4, then join its hotspot or connect both devices to the same Wi-Fi network.",
            p,
        ))
        .child(
            row()
                .w_full()
                .gap(8.)
                .items_end()
                .flex_wrap()
                .child(
                    rune_kit::Field::new()
                        .label("Reader address")
                        .control(text_field(
                            &x.address,
                            "xteink-address",
                            "X4 reader address",
                            "Automatic discovery",
                            p,
                            !s.busy,
                            |s: &mut State| &mut s.devices.xteink.address,
                        ))
                        .build(kit)
                        .grow(2.)
                        .min_w(180.),
                )
                .child(
                    rune_kit::Field::new()
                        .label("Destination folder")
                        .control(text_field(
                            &x.directory,
                            "xteink-directory",
                            "X4 destination folder",
                            "/",
                            p,
                            !s.busy,
                            |s: &mut State| &mut s.devices.xteink.directory,
                        ))
                        .build(kit)
                        .grow(1.)
                        .min_w(120.),
                )
                .child(if x.state.is_some() {
                    tonal_button(
                        "xteink-connect",
                        "Save settings",
                        p,
                        !s.busy,
                        |s, _| s.save_xteink(),
                    )
                } else {
                    filled_button(
                        "xteink-connect",
                        "Save and connect",
                        p,
                        !s.busy,
                        |s, _| s.save_xteink(),
                    )
                }),
        );
    if !x.status.is_empty() {
        section_body = section_body.child(
            muted(&x.status, p)
                .key("xteink-status")
                .w_full()
                .min_w(0.)
                .wrap_anywhere(),
        );
    }
    if let Some(st) = &x.state {
        let reader = &st.session.reader;
        let info = &reader.status;
        let number = |k: &str| {
            info[k]
                .as_u64()
                .or_else(|| info[k].as_str().and_then(|v| v.parse().ok()))
        };
        let mut details_row = row().w_full().center_y().gap(8.).flex_wrap().child(
            badge(
                crate::theme::plural(st.books.len(), "book", "books"),
                BadgeTone::Neutral,
                p,
            )
            .key("xteink-book-count"),
        );
        if let Some(v) = info["version"].as_str() {
            details_row = details_row.child(badge(v, BadgeTone::Subtle, p).key("xteink-version"));
        }
        if let Some(total) = number("totalBytes") {
            let free = total.saturating_sub(number("usedBytes").unwrap_or(0));
            details_row = details_row.child(
                muted(
                    format!(
                        "{} of {} free",
                        crate::ui::format_file_size(free),
                        crate::ui::format_file_size(total)
                    ),
                    p,
                )
                .key("xteink-storage-free"),
            );
        }
        let mut send_row = row().gap(8.).center_y().flex_wrap().child(filled_button(
            "xteink-send",
            "Send selected book",
            p,
            !s.busy && s.book().is_some_and(|b| !b.formats.is_empty()),
            |s, _| s.xteink_send(),
        ));
        if s.selected_books.len() >= 2 {
            send_row = send_row.child(tonal_button(
                "xteink-send-checked",
                &format!("Send {} selected books", s.selected_books.len()),
                p,
                !s.busy && s.any_selected_book_has_formats(),
                |s, _| s.send_x4(&s.selected_book_ids()),
            ));
        }
        let mut connected = col()
            .key("xteink-connected")
            .w_full()
            .gap(12.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .flex_wrap()
                    .child(badge("Connected", BadgeTone::Success, p))
                    .child(
                        crate::theme::title_sm(&reader.identity, p)
                            .min_w(0.)
                            .truncate(),
                    ),
            )
            .child(details_row)
            .child(
                send_row
                    .child(button("xteink-refresh", "Refresh", p, !s.busy, |s, _| {
                        s.xteink_work("Reading X4…", None, |_| Ok("X4 refreshed.".into()))
                    }))
                    .child(crate::ui::segmented_control(
                        "xteink-browse",
                        "X4 view",
                        &["Books", "Files"],
                        usize::from(x.browse),
                        p,
                        !s.busy,
                        |s, idx, _| {
                            let x = &mut s.devices.xteink;
                            x.browse = idx == 1;
                            x.selection = None;
                            x.confirm = None;
                        },
                    ))
                    .child(button("xteink-eject", "Eject X4", p, !s.busy, |s, _| {
                        let x = &mut s.devices.xteink;
                        if let Some(st) = x.state.take() {
                            let id = st.session.reader.identity;
                            x.ejected_identity = Some(id.clone());
                            if let Some(m) = &x.monitor {
                                let _ = m.commands.send(Command::Eject(id));
                            }
                        }
                        x.selection = None;
                        x.confirm = None;
                        x.status = "X4 ejected.".into();
                        s.sync_on_device_filter();
                    })),
            );
        if let Some((dir, e)) = &x.confirm {
            connected = connected.child(confirm_remove_box(dir, e, s.busy, p));
        }
        let mut browser = col()
            .key(if x.browse {
                "xteink-files"
            } else {
                "xteink-books"
            })
            .w_full()
            .gap(8.);
        if x.browse {
            let parent = st
                .dir
                .rsplit_once('/')
                .map(|x| if x.0.is_empty() { "/" } else { x.0 })
                .unwrap_or("/")
                .to_owned();
            browser = browser.child(
                row()
                    .key("xteink-dir-header")
                    .w_full()
                    .min_w(0.)
                    .gap(8.)
                    .center_y()
                    .child(button(
                        "xteink-up",
                        "Up",
                        p,
                        !s.busy && st.dir != "/",
                        move |s, _| {
                            s.xteink_work("Opening folder…", Some(parent.clone()), |_| {
                                Ok(String::new())
                            })
                        },
                    ))
                    .child(
                        muted(&st.dir, p)
                            .grow(1.)
                            .min_w(0.)
                            .truncate()
                            .help(st.dir.clone()),
                    ),
            );
            for (i, e) in st.entries.iter().enumerate() {
                let path = format!("{}/{}", st.dir.trim_end_matches('/'), e.name);
                let mut line = row()
                    .key(format!("xteink-entry-row-{i}"))
                    .w_full()
                    .gap(8.)
                    .center_y();
                if e.folder {
                    line = line.child(
                        row().key("folder").grow(1.).min_w(0.).child(
                            crate::theme::value_button(format!("{}/", e.name))
                                .variant(rune_kit::ButtonVariant::Outline)
                                .disabled(s.busy)
                                .on_press(move |s: &mut State| {
                                    s.xteink_work("Opening folder…", Some(path.clone()), |_| {
                                        Ok(String::new())
                                    })
                                })
                                .build(kit)
                                .max_w_full()
                                .key(format!("xteink-enter-{i}")),
                        ),
                    )
                } else {
                    line = line.child(muted(&e.name, p).key("file").truncate().grow(1.).min_w(0.))
                }
                let selection = (st.dir.clone(), e.clone());
                browser = browser.child(
                    line.child(
                        rune_kit::Button::new("Remove…")
                            .control_size(rune_kit::ControlSize::Small)
                            .variant(rune_kit::ButtonVariant::Danger)
                            .skin_with(move |skin| {
                                skin.fill(p.error_container)
                                    .ink(p.on_error_container)
                                    .icon(p.on_error_container)
                            })
                            .disabled(s.busy)
                            .on_press(move |s: &mut State| {
                                s.devices.xteink.confirm = Some(selection.clone());
                            })
                            .build(kit)
                            .max_w_full()
                            .key(format!("xteink-file-remove-{i}")),
                    ),
                );
            }
            if st.entries.is_empty() {
                browser = browser.child(muted("This folder is empty.", p).key("xteink-dir-empty"));
            }
        } else {
            if let Some(b) = x.selection.and_then(|i| st.books.get(i)) {
                let mut actions = row()
                    .key("xteink-selection-actions")
                    .w_full()
                    .gap(8.)
                    .flex_wrap()
                    .child(button(
                        "xteink-save",
                        "Save copy…",
                        p,
                        !s.busy,
                        |s, tx| s.xteink_receive(tx, false),
                    ))
                    .child(tonal_button(
                        "xteink-import",
                        "Add to library",
                        p,
                        !s.busy && s.library.is_some(),
                        |s, tx| s.xteink_receive(tx, true),
                    ))
                    .child(button(
                        "xteink-match",
                        "Find in library",
                        p,
                        !s.busy && s.library.is_some(),
                        |s, _| s.xteink_library_match(),
                    ));
                if let Ok((dir, name)) = bindery_devices::xteink::split_file(&b.path) {
                    let selection = (
                        dir.to_owned(),
                        Entry {
                            name: name.to_owned(),
                            folder: false,
                            size: b.size,
                        },
                    );
                    actions = actions.child(danger_button(
                        "xteink-remove",
                        "Remove from reader…",
                        p,
                        !s.busy,
                        false,
                        move |s, _| s.devices.xteink.confirm = Some(selection.clone()),
                    ));
                }
                browser = browser.child(actions);
            }
            for (i, b) in st.books.iter().enumerate() {
                let selected = x.selection == Some(i);
                let authors = b.authors.join(" & ");
                let mut row_el = rune_kit::SidebarRow::new(&b.title)
                    .selected(selected)
                    .on_select(move |s: &mut State, _| {
                        if !s.busy {
                            s.devices.xteink.selection = Some(i);
                            s.devices.xteink.confirm = None;
                        }
                    });
                if !authors.is_empty() {
                    row_el = row_el.subtitle(authors);
                }
                browser = browser.child(row_el.build(kit).key(format!("xteink-book-{i}")));
            }
            if st.books.is_empty() {
                browser = browser
                    .child(muted("No books on this X4 reader yet.", p).key("xteink-books-empty"));
            }
        }
        section_body = section_body.child(connected.child(browser));
    }
    section_body = section_body.child(
        muted(
            "Readers with Calibre Transfer (such as X4 Pro or CrossPoint) connect through Wireless reader above; wired USB readers appear under USB e-readers.",
            p,
        )
        .key("xteink-pro-hint")
        .w_full()
        .min_w(0.),
    );
    let panel = rune_kit::Collapsible::new("XTEINK X4 (PC Transfer)", x.expanded)
        .title_with(move |_, _| heading("XTEINK X4 (PC Transfer)", 18., p))
        .arrow_always()
        .arrow_end()
        .on_toggle(|s: &mut State| {
            s.devices.xteink.expanded = !s.devices.xteink.expanded;
            if !s.devices.xteink.expanded {
                s.devices.xteink.confirm = None;
            }
        })
        .child(section_body)
        .build(kit)
        .key("xteink-panel");
    card(p).key("device-card-xteink").child(panel)
}

fn confirm_remove_box(dir: &str, e: &Entry, busy: bool, p: Palette) -> El {
    let dir = dir.to_owned();
    let entry = e.clone();
    crate::theme::confirmation(
        format!(
            "Remove {}{} from this reader?",
            e.name,
            if e.folder {
                " and everything inside it"
            } else {
                ""
            }
        ),
        button("xteink-keep", "Cancel", p, !busy, |s, _| {
            s.devices.xteink.confirm = None
        }),
        danger_button(
            "xteink-confirm",
            "Remove from reader",
            p,
            !busy,
            true,
            move |s, _| {
                let dir = dir.clone();
                let entry = entry.clone();
                s.xteink_work("Removing from X4…", None, move |r| {
                    r.remove(&dir, &entry).map_err(|e| e.to_string())?;
                    Ok(format!("Removed {}.", entry.name))
                });
            },
        ),
        p,
    )
    .key("xteink-confirm-box")
}
