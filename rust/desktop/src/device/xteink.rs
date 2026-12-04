use super::*;
use calibre_devices::xteink::{Book, Entry, Session, Settings};
use rune::text_input;
use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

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
// Discovery runs independently of the library job queue, as the stock device
// manager does. A slow multicast name resolver cannot stall GUI or USB work.
enum Presence {
    Found(Box<Snapshot>),
    Away(String),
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
    fn start(endpoint: String, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = None::<Session>;
            let mut ejected = None::<String>;
            let mut previous_error = String::new();
            loop {
                let event = if let Some(s) = &reader {
                    if let Err(err) = s.reader.check(1) {
                        reader = None;
                        Some(Presence::Away(err.to_string()))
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
                            ejected = None;
                            let msg = e.to_string();
                            if previous_error == msg {
                                None
                            } else {
                                previous_error = msg.clone();
                                Some(Presence::Away(msg))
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
    monitor: Option<Monitor>,
    state: Option<Box<Snapshot>>,
    status: String,
    browse: bool,
    selection: Option<usize>,
    confirm: Option<(String, Entry)>,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            expanded: false,
            address: TextEdit::new(""),
            directory: TextEdit::new("/"),
            saved: Settings::default(),
            monitor: None,
            state: None,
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
            x.monitor = Some(Monitor::start(x.saved.endpoint.clone(), wake));
        }
    }
    pub(super) fn poll_xteink(&mut self) -> bool {
        let x = &mut self.devices.xteink;
        let Some(m) = x.monitor.as_ref() else {
            return false;
        };
        let mut change = false;
        for e in m.events.try_iter() {
            change = true;
            x.selection = None;
            x.confirm = None;
            match e {
                Presence::Found(v) => {
                    x.state = Some(v);
                    x.status.clear();
                }
                Presence::Away(msg) => {
                    x.state = None;
                    x.status = msg
                }
            }
        }
        change
    }
    fn save_xteink(&mut self) {
        let x = &mut self.devices.xteink;
        match (Settings {
            endpoint: x.address.text.clone(),
            directory: x.directory.text.clone(),
        })
        .save()
        {
            Ok(settings) => {
                let endpoint_changed = x.saved.endpoint != settings.endpoint;
                x.saved = settings;
                x.directory = TextEdit::new(&x.saved.directory);
                if endpoint_changed {
                    x.state = None;
                    x.selection = None;
                    x.confirm = None;
                    if let Some(wake) = self.devices.waker.clone() {
                        x.monitor = Some(Monitor::start(x.saved.endpoint.clone(), wake));
                    }
                } else if let Some(m) = &x.monitor {
                    let _ = m.commands.send(Command::Probe);
                }
                x.status = "Searching for the X4…".into();
            }
            Err(e) => x.status = e.to_string(),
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
        self.run(label, move || {
            let result = operation(&s);
            let message = match result {
                Ok(msg) | Err(msg) => msg,
            };
            Ok(Update::Xteink(Response {
                identity: s.reader.identity.clone(),
                snapshot: Snapshot::load(s, dir),
                message,
            }))
        });
    }
    pub(crate) fn apply_xteink(&mut self, r: Response) {
        let x = &mut self.devices.xteink;
        if x.state
            .as_ref()
            .is_none_or(|s| s.session.reader.identity != r.identity)
        {
            self.message = "Reader disconnected during transfer".into();
            return;
        }
        x.selection = None;
        x.confirm = None;
        match r.snapshot {
            Ok(s) => {
                x.state = Some(Box::new(s));
                self.message = r.message;
            }
            Err(e) => {
                x.status = e.to_string();
                self.message = if r.message.is_empty() {
                    e.to_string()
                } else {
                    format!("{}. Refresh failed: {e}", r.message)
                };
            }
        }
    }
    fn xteink_send(&mut self) {
        let (Some(root), Some(id)) = (self.root(), self.selected) else {
            return;
        };
        let dir = self.devices.xteink.saved.directory.clone();
        self.xteink_work("Sending selected EPUB to X4…", None, move |s| {
            let b = TransferBook::from_library(&root, id, &["epub".into()])
                .map_err(|e| e.to_string())?;
            let path = s.send(&dir, &b).map_err(|e| e.to_string())?;
            Ok(format!("Sent and verified {path}"))
        });
    }
    fn xteink_library_match(&mut self) {
        let x = &self.devices.xteink;
        let (Some(book), Some(root)) = (
            x.state
                .as_ref()
                .and_then(|st| x.selection.and_then(|i| st.books.get(i))),
            self.root(),
        ) else {
            return;
        };
        match book.library_id(&root) {
            Ok(Some(id)) => {
                self.devices.visible = false;
                self.query = TextEdit::new("");
                self.select(Some(id));
                self.filter();
                self.message.clear();
            }
            Ok(None) => self.message = "This reader book has no match in the open library".into(),
            Err(e) => self.message = e.to_string(),
        }
    }
    fn xteink_receive(&mut self, tx: &mut Tx, import: bool) {
        let x = &self.devices.xteink;
        let Some(st) = &x.state else { return };
        let Some(b) = x.selection.and_then(|i| st.books.get(i)) else {
            return;
        };
        let session = st.session.clone();
        let path = b.path.clone();
        let name = path.rsplit('/').next().unwrap_or("book.epub").to_string();
        if import {
            let Some(root) = self.root() else { return };
            self.run("Adding X4 book to library…", move || {
                let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let book = tmp.path().join(&name);
                session.download(&path, &book).map_err(|e| e.to_string())?;
                let (_, warning) =
                    calibre_catalogue::import_file(&root, &book).map_err(|e| e.to_string())?;
                Ok(Update::Catalogue(
                    crate::Library::open(&root)?,
                    warning.unwrap_or_else(|| format!("Added {name}")),
                ))
            });
        } else {
            tx.save_file(
                FileDialogOptions {
                    file_name: Some(name),
                    ..dialog("Save X4 book")
                },
                move |s: &mut State, answer, _| {
                    if let Some(dest) = s.picked(answer) {
                        let remote = path.clone();
                        let reader = session.clone();
                        s.run("Saving X4 book…", move || {
                            reader.download(&remote, &dest).map_err(|e| e.to_string())?;
                            Ok(Update::Notice(format!("Saved {}", dest.display())))
                        });
                    }
                },
            );
        }
    }
}
pub(super) fn view(s: &State, t: Theme) -> El {
    let x = &s.devices.xteink;
    let mut page = col().gap(6.).child(button(
        "xteink-panel",
        if x.expanded {
            "Close XTEINK controls"
        } else {
            "XTEINK X4 · PC Transfer"
        },
        t,
        true,
        |s, _| s.devices.xteink.expanded = !s.devices.xteink.expanded,
    ));
    if !x.expanded {
        return page;
    }
    page=page.child(heading("X4 · PC Transfer",18.,t)).child(muted("Open PC Transfer on the X4. Join its hotspot or connect both devices to the same Wi-Fi.",t))
        .child(row().gap(6.).center_y().child(muted("Reader address",t)).child(
            text_input(&x.address,type_::BODY).key("xteink-address").label("X4 reader address").placeholder("Automatic discovery",t.text_secondary).single_line().w(172.).h(32.).px(6.).fill(t.card).color(t.text)
            .on_edit(|s:&mut State|&mut s.devices.xteink.address))
        .child(muted("Destination",t)).child(text_input(&x.directory,type_::BODY).key("xteink-directory").label("X4 destination folder").single_line().w(110.).h(32.).px(6.).fill(t.card).color(t.text).on_edit(|s:&mut State|&mut s.devices.xteink.directory))
        .child(button("xteink-connect","Save and connect",t,!s.busy,|s,_|s.save_xteink())));
    if !x.status.is_empty() {
        page = page.child(muted(&x.status, t))
    }
    if let Some(st) = &x.state {
        let reader = &st.session.reader;
        let info = &reader.status;
        let number = |k: &str| {
            info[k]
                .as_u64()
                .or_else(|| info[k].as_str().and_then(|v| v.parse().ok()))
        };
        let mut title = format!("{} · {} books", reader.identity, st.books.len());
        if let Some(v) = info["version"].as_str() {
            title += &format!(" · {v}")
        }
        if let Some(total) = number("totalBytes") {
            title += &format!(
                " · {} of {total} bytes free",
                total.saturating_sub(number("usedBytes").unwrap_or(0))
            )
        }
        page = page.child(heading(title, 16., t)).child(
            row()
                .gap(5.)
                .child(button(
                    "xteink-send",
                    "Send selected EPUB",
                    t,
                    !s.busy && s.selected.is_some(),
                    |s, _| s.xteink_send(),
                ))
                .child(button("xteink-refresh", "Refresh", t, !s.busy, |s, _| {
                    s.xteink_work("Reading X4…", None, |_| Ok("X4 refreshed".into()))
                }))
                .child(button(
                    "xteink-browse",
                    if x.browse {
                        "Show books"
                    } else {
                        "Browse files"
                    },
                    t,
                    !s.busy,
                    |s, _| {
                        let x = &mut s.devices.xteink;
                        x.browse = !x.browse;
                        x.selection = None;
                        x.confirm = None;
                    },
                ))
                .child(button("xteink-eject", "Eject X4", t, !s.busy, |s, _| {
                    let x = &mut s.devices.xteink;
                    if let Some(st) = x.state.take()
                        && let Some(m) = &x.monitor
                    {
                        let _ = m.commands.send(Command::Eject(st.session.reader.identity));
                    }
                    x.selection = None;
                    x.confirm = None;
                    x.status = "X4 ejected".into();
                })),
        );
        if let Some((dir, e)) = &x.confirm {
            page = page
                .child(muted(
                    format!(
                        "Delete {}{} from this reader permanently?",
                        e.name,
                        if e.folder {
                            " and everything inside it"
                        } else {
                            ""
                        }
                    ),
                    t,
                ))
                .child(
                    row()
                        .gap(5.)
                        .child(button(
                            "xteink-confirm",
                            "Delete permanently",
                            t,
                            !s.busy,
                            {
                                let dir = dir.clone();
                                let entry = e.clone();
                                move |s, _| {
                                    let dir = dir.clone();
                                    let entry = entry.clone();
                                    s.xteink_work("Deleting from X4…", None, move |r| {
                                        r.remove(&dir, &entry).map_err(|e| e.to_string())?;
                                        Ok(format!("Deleted {}", entry.name))
                                    });
                                }
                            },
                        ))
                        .child(button("xteink-keep", "Keep", t, !s.busy, |s, _| {
                            s.devices.xteink.confirm = None
                        })),
                );
        }
        if x.browse {
            let parent = st
                .dir
                .rsplit_once('/')
                .map(|x| if x.0.is_empty() { "/" } else { x.0 })
                .unwrap_or("/")
                .to_owned();
            page = page.child(
                row()
                    .gap(6.)
                    .child(button(
                        "xteink-up",
                        "Up",
                        t,
                        !s.busy && st.dir != "/",
                        move |s, _| {
                            s.xteink_work("Opening folder…", Some(parent.clone()), |_| {
                                Ok(String::new())
                            })
                        },
                    ))
                    .child(muted(&st.dir, t)),
            );
            for (i, e) in st.entries.iter().enumerate() {
                let path = format!("{}/{}", st.dir.trim_end_matches('/'), e.name);
                let mut line = row().gap(6.);
                if e.folder {
                    line = line.child(button(
                        &format!("xteink-enter-{i}"),
                        &format!("{}/", e.name),
                        t,
                        !s.busy,
                        move |s, _| {
                            s.xteink_work("Opening folder…", Some(path.clone()), |_| {
                                Ok(String::new())
                            })
                        },
                    ))
                } else {
                    line = line.child(muted(&e.name, t))
                }
                let selection = (st.dir.clone(), e.clone());
                page = page.child(line.child(button(
                    &format!("xteink-file-remove-{i}"),
                    "Delete…",
                    t,
                    !s.busy,
                    move |s, _| s.devices.xteink.confirm = Some(selection.clone()),
                )));
            }
        } else {
            if let Some(b) = x.selection.and_then(|i| st.books.get(i)) {
                let (dir, name) = calibre_devices::xteink::split_file(&b.path).unwrap();
                let selection = (
                    dir.to_owned(),
                    Entry {
                        name: name.to_owned(),
                        folder: false,
                        size: b.size,
                    },
                );
                page = page.child(
                    row()
                        .gap(6.)
                        .child(button("xteink-save", "Save copy", t, !s.busy, |s, tx| {
                            s.xteink_receive(tx, false)
                        }))
                        .child(button(
                            "xteink-match",
                            "Find in library",
                            t,
                            !s.busy && s.library.is_some(),
                            |s, _| s.xteink_library_match(),
                        ))
                        .child(button(
                            "xteink-import",
                            "Add to library",
                            t,
                            !s.busy && s.library.is_some(),
                            |s, tx| s.xteink_receive(tx, true),
                        ))
                        .child(button(
                            "xteink-remove",
                            "Delete book…",
                            t,
                            !s.busy,
                            move |s, _| s.devices.xteink.confirm = Some(selection.clone()),
                        )),
                );
            }
            for (i, b) in st.books.iter().enumerate() {
                page = page.child(button(
                    &format!("xteink-book-{i}"),
                    &format!("{} · {}", b.title, b.authors.join(", ")),
                    t,
                    !s.busy && x.selection != Some(i),
                    move |s, _| {
                        s.devices.xteink.selection = Some(i);
                        s.devices.xteink.confirm = None;
                    },
                ));
            }
        }
    }
    page.child(muted("X4 Pro uses the wireless connection below. Open Calibre Transfer → Search on the Pro and select this computer.",t))
}
