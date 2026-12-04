#![forbid(unsafe_code)]
mod actions;
mod bookstores;
mod cover;
mod device;
mod library;
mod metadata;
mod preferences;
mod ui;

use actions::Result;
use library::{Book, Library};
use rune::{AppSpec, FileDialogOptions, Latest, TextEdit, Tx};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

const PAGE_SIZE: usize = 40;
enum Update {
    Drivers(Vec<calibre_devices::Driver>),
    Folder(PathBuf, Vec<calibre_devices::DeviceBook>, String),
    Catalogue(Library, String),
    Notice(String),
    Stores(bookstores::Response),
    Lookup(metadata::LookupQuery, metadata::Downloaded),
}

struct State {
    devices: device::Devices,
    bookstores: bookstores::Bookstores,
    images: Option<rune::ImageCache>,
    cover: Option<rune::Image>,
    library: Option<Library>,
    selected: Option<i64>,
    confirming_removal: bool,
    format: usize,
    query: TextEdit,
    editor: Option<metadata::Editor>,
    page: usize,
    matches: Vec<usize>,
    job: Latest<Result<Update>>,
    busy: bool,
    message: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            devices: Default::default(),
            bookstores: Default::default(),
            images: None,
            cover: None,
            library: None,
            selected: None,
            confirming_removal: false,
            format: 0,
            query: TextEdit::new(""),
            editor: None,
            page: 0,
            matches: Vec::new(),
            job: Latest::default(),
            busy: false,
            message: String::new(),
        }
    }
}

impl State {
    fn init() -> Self {
        let mut state = Self::default();
        if let Some(path) = std::env::args_os()
            .skip_while(|arg| arg != "--library")
            .nth(1)
            .or_else(|| std::env::var_os("CALIBRE_RUNE_LIBRARY"))
            .or_else(|| preferences::last_library().map(PathBuf::into_os_string))
        {
            match Library::open(Path::new(&path)) {
                Ok(lib) => state.set_library(lib),
                Err(e) => state.message = e,
            }
        }
        state
    }

    fn set_library(&mut self, lib: Library) {
        if self.root().as_deref() != Some(&lib.root) {
            self.selected = None;
            self.query = TextEdit::new("");
        }
        self.library = Some(lib);
        self.editor = None;
        self.filter();
    }

    fn root(&self) -> Option<PathBuf> {
        self.library.as_ref().map(|l| l.root.clone())
    }

    fn book(&self) -> Option<&Book> {
        let id = self.selected?;
        self.library.as_ref()?.books.iter().find(|b| b.id == id)
    }

    fn select(&mut self, id: Option<i64>) {
        self.selected = id;
        self.confirming_removal = false;
        self.load_cover();
        self.format = 0;
        self.editor = None;
    }

    fn load_cover(&mut self) {
        self.cover = self
            .library
            .as_ref()
            .zip(self.book())
            .and_then(|(lib, book)| {
                let path = book.cover(&lib.root)?;
                // Calibre replaces cover.jpg in place. Key this preview by its bytes so
                // an older rendered frame cannot keep the previous cover on screen.
                Some(
                    self.images
                        .as_ref()?
                        .load_scaled(std::fs::read(path).ok()?, 190., 2.),
                )
            });
    }

    fn filter(&mut self) {
        let Some(lib) = &self.library else { return };
        let query = self.query.text.trim().to_lowercase();
        self.matches = lib
            .books
            .iter()
            .enumerate()
            .filter(|(_, b)| b.matches(&query))
            .map(|(i, _)| i)
            .collect();
        let pos = self
            .matches
            .iter()
            .position(|&i| Some(lib.books[i].id) == self.selected);
        self.page = pos.unwrap_or_default() / PAGE_SIZE;
        let selected = self
            .matches
            .get(pos.unwrap_or_default())
            .map(|&i| lib.books[i].id);
        self.select(selected);
    }

    fn change_page(&mut self, next: usize) {
        let Some(lib) = &self.library else { return };
        if let Some(&index) = self.matches.get(next * PAGE_SIZE) {
            self.page = next;
            self.select(Some(lib.books[index].id));
        }
    }

    fn run(&mut self, label: &str, task: impl FnOnce() -> Result<Update> + Send + 'static) {
        if self.busy {
            return;
        }
        self.message = label.into();
        self.busy = true;
        self.job.request((), move |()| task());
    }

    fn picked<T, E: std::fmt::Display>(
        &mut self,
        result: std::result::Result<Option<T>, E>,
    ) -> Option<T> {
        match result {
            Ok(answer) => answer,
            Err(e) => {
                self.message = e.to_string();
                None
            }
        }
    }

    fn open(&mut self, tx: &mut Tx, create: bool) {
        let title = if create {
            "Choose an empty folder for the new library"
        } else {
            "Open a calibre library"
        };
        tx.open_folder(dialog(title), move |s: &mut State, answer, _| {
            if let Some(path) = s.picked(answer) {
                s.run("Opening library…", move || {
                    let lib = if create {
                        actions::create(&path)?
                    } else {
                        Library::open(&path)?
                    };
                    let message = preferences::remember(&lib.root)
                        .err()
                        .map_or_else(String::new, |e| {
                            format!("Opened library. Could not remember it: {e}")
                        });
                    Ok(Update::Catalogue(lib, message))
                });
            }
        });
    }

    fn refresh(&mut self) {
        if let Some(path) = self.root() {
            self.run("Refreshing library…", move || {
                Ok(Update::Catalogue(Library::open(&path)?, String::new()))
            });
        }
    }

    fn import(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if let Some(root) = self.root() {
            self.run("Adding books…", move || {
                let summary = actions::import(&root, &files)?;
                Ok(Update::Catalogue(
                    Library::open(&root)?,
                    summary.trim().to_string(),
                ))
            });
        }
    }

    fn selected_path(&mut self) -> Option<PathBuf> {
        let lib = self.library.as_ref()?;
        let book = self.book()?;
        match book.file(&lib.root, book.formats.get(self.format)?) {
            Ok(path) => Some(path),
            Err(e) => {
                self.message = e.to_string();
                None
            }
        }
    }

    fn launch(&mut self, tool: &str, args: &[&OsStr]) {
        self.message = match actions::launch(tool, args) {
            Ok(()) => format!("Opened {tool}"),
            Err(e) => e,
        };
    }

    fn tools_action(&mut self, action: &str) {
        let url = format!("calibre://{action}");
        if let Some(path) = self.root() {
            self.launch(
                "calibre",
                &[
                    OsStr::new("--with-library"),
                    path.as_os_str(),
                    OsStr::new(&url),
                ],
            );
        } else {
            self.launch("calibre", &[OsStr::new(&url)]);
        }
    }

    fn full_calibre(&mut self) {
        if let Some(path) = self.root() {
            self.launch("calibre", &[OsStr::new("--with-library"), path.as_os_str()]);
        } else {
            self.launch("calibre", &[]);
        }
    }

    fn export_copy(&mut self, tx: &mut Tx) {
        let (Some(root), Some(src)) = (self.root(), self.selected_path()) else {
            return;
        };
        let options = FileDialogOptions {
            file_name: src.file_name().map(|s| s.to_string_lossy().into_owned()),
            ..dialog("Save a copy of the selected format")
        };
        tx.save_file(options, move |s: &mut State, answer, _| {
            if let Some(out) = s.picked(answer) {
                s.run("Saving a copy…", move || {
                    actions::export_copy(&root, &src, &out)?;
                    Ok(Update::Notice(format!("Saved {}", out.display())))
                });
            }
        });
    }

    fn remove_book(&mut self) {
        if !self.confirming_removal {
            return;
        }
        let (Some(root), Some(id)) = (self.root(), self.selected) else {
            return;
        };
        self.confirming_removal = false;
        self.run("Removing book…", move || {
            actions::checked(actions::database(&root, "remove")?.arg(id.to_string()))?;
            Ok(Update::Catalogue(
                Library::open(&root)?,
                "Book removed".into(),
            ))
        });
    }

    fn convert(&mut self, tx: &mut Tx) {
        let (Some(root), Some(src)) = (self.root(), self.selected_path()) else {
            return;
        };
        let options = FileDialogOptions {
            file_name: src
                .with_extension("epub")
                .file_name()
                .map(|s| s.to_string_lossy().into_owned()),
            ..dialog("Convert to file · choose the output format by filename extension")
        };
        tx.save_file(options, move |s: &mut State, answer, _| {
            if let Some(out) = s.picked(answer) {
                s.run("Converting book…", move || {
                    actions::convert(&root, &src, &out)?;
                    Ok(Update::Notice(format!("Saved {}", out.display())))
                });
            }
        });
    }
}

fn dialog(title: &str) -> FileDialogOptions {
    FileDialogOptions {
        title: title.into(),
        ..Default::default()
    }
}

fn main() {
    let spec = AppSpec {
        min_size: Some((780.0, 520.0)),
        setup: Some(|s: &mut State, w| {
            s.job.set_waker(w.clone());
            s.images = Some(rune::ImageCache::new(w));
            s.load_cover();
        }),
        poll: Some(|s: &mut State, _, _| {
            let Some(res) = s.job.take() else {
                return false;
            };
            s.busy = false;
            match res {
                Ok(Update::Catalogue(lib, message)) => {
                    s.set_library(lib);
                    s.message = message;
                }
                Ok(Update::Drivers(drivers)) => {
                    s.devices.drivers = drivers;
                    s.message.clear();
                }
                Ok(Update::Folder(dir, books, msg)) => {
                    s.devices.folder = Some(dir);
                    s.devices.books = books;
                    s.message = msg;
                }
                Ok(Update::Lookup(query, result)) => s.received_lookup(query, result),
                Ok(Update::Stores(response)) => s.apply_stores(response),
                Ok(Update::Notice(m)) | Err(m) => s.message = m,
            }
            true
        }),
        ..AppSpec::new("calibre · Library", (1100.0, 720.0), State::init, ui::view)
    };
    rune::App::new(spec).run();
}
