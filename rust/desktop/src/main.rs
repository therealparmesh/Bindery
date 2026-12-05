#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#![forbid(unsafe_code)]
mod actions;
mod attachments;
mod conversion_settings;
mod cover;
mod device;
mod duplicates;
mod epub_settings;
mod export_settings;
mod full_text;
mod kepub_settings;
mod library;
mod metadata;
mod preferences;
mod protected;
#[cfg(test)]
mod tests;
mod theme;
mod tools;
mod ui;

use actions::Result;
use library::{Book, Library};
use rune::{AppSpec, FileDialogOptions, Latest, TextEdit, Tx};
use std::path::{Path, PathBuf};

const PAGE_SIZE: usize = 40;
enum Update {
    FullText(calibre_catalogue::full_text::Results),
    Attachments(PathBuf, i64, Vec<calibre_catalogue::data_files::Entry>),
    Duplicates(Library, duplicates::Batch),
    Kobo(PathBuf, Vec<calibre_catalogue::protected::kobo::Book>),
    Repair(PathBuf, Result<Vec<calibre_repair::Preview>>),
    Xteink(device::xteink::Response),
    Mtp(device::mtp::Response),
    Folder(
        PathBuf,
        Vec<calibre_devices::DeviceBook>,
        Option<device::Mounted>,
        String,
    ),
    Catalogue(Library, String),
    LibraryCheck(calibre_catalogue::check::Report),
    DeviceConverted(Library, device::convert::AfterConversion),
    Notice(String),
    Lookup(i64, metadata::LookupQuery, metadata::Downloaded),
}

struct State {
    full_text: Option<full_text::Pane>,
    attachments: Option<attachments::Pane>,
    format_change: Option<attachments::FormatChange>,
    duplicate_review: Option<duplicates::Batch>,
    protected: protected::Pane,
    tools_visible: bool,
    tools: tools::Tools,
    devices: device::Devices,
    images: Option<rune::ImageCache>,
    cover: Option<rune::Image>,
    library: Option<Library>,
    selected: Option<i64>,
    confirming_removal: bool,
    format: usize,
    conversion_visible: bool,
    conversion_editor: Option<conversion_settings::Editor>,
    epub_editor: Option<epub_settings::Editor>,
    kepub_editor: Option<kepub_settings::Editor>,
    export_editor: Option<export_settings::Editor>,
    query: TextEdit,
    order: usize,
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
            full_text: None,
            attachments: None,
            format_change: None,
            duplicate_review: None,
            protected: Default::default(),
            tools_visible: false,
            tools: Default::default(),
            devices: Default::default(),
            images: None,
            cover: None,
            library: None,
            selected: None,
            confirming_removal: false,
            format: 0,
            conversion_visible: false,
            conversion_editor: None,
            epub_editor: None,
            kepub_editor: None,
            export_editor: None,
            query: TextEdit::new(""),
            order: 0,
            editor: None,
            page: 0,
            matches: Vec::new(),
            job: Latest::default(),
            busy: false,
            message: String::new(),
        }
    }
}

fn parse_library_arg(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Option<std::ffi::OsString> {
    loop {
        match args.next() {
            Some(arg) if arg == "--library" => return args.next(),
            Some(_) => continue,
            None => return None,
        }
    }
}

impl State {
    fn init() -> Self {
        let mut state = Self::default();
        let cli_library = parse_library_arg(std::env::args_os().skip(1));
        if let Some(path) = cli_library
            .or_else(|| std::env::var_os("CALIBRE_RUNE_LIBRARY"))
            .or_else(|| preferences::last_library().map(PathBuf::into_os_string))
        {
            match Library::open(Path::new(&path)) {
                Ok(lib) => {
                    let remembered = preferences::remember(&lib.root);
                    state.set_library(lib);
                    if let Err(e) = remembered {
                        state.message = format!("Opened library. Could not remember it: {e}");
                    }
                }
                Err(e) => state.message = e,
            }
        }
        state
    }

    fn set_library(&mut self, lib: Library) {
        if self.root().as_deref() != Some(&lib.root) {
            self.full_text = None;
            self.devices.disconnect();
            self.duplicate_review = None;
            self.protected = Default::default();
            self.tools = Default::default();
            self.export_editor = None;
            self.selected = None;
            self.query = TextEdit::new("");
        }
        self.library = Some(lib);
        self.library_device_connections();
        self.tools.check_report = None;
        if self.tools_visible {
            self.refresh_trash();
        }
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
        self.attachments = None;
        self.format_change = None;
        self.format = 0;
        self.conversion_editor = None;
        self.epub_editor = None;
        self.kepub_editor = None;
        self.conversion_visible = false;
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
        let query = lib.search(&self.query.text);
        self.matches = lib
            .books
            .iter()
            .enumerate()
            .filter(|(_, b)| query.matches(b))
            .map(|(i, _)| i)
            .collect();
        match self.order {
            1 => self
                .matches
                .sort_by_cached_key(|&i| lib.books[i].authors.join(" & ").to_lowercase()),
            2 => self.matches.sort_by(|&a, &b| {
                let (ba, bb) = (&lib.books[a], &lib.books[b]);
                match (&ba.series, &bb.series) {
                    (Some(sa), Some(sb)) => sa
                        .to_lowercase()
                        .cmp(&sb.to_lowercase())
                        .then_with(|| {
                            let idx = |book: &Book| {
                                book.extra
                                    .get("series_index")
                                    .and_then(|v| v.first())
                                    .and_then(|s| s.parse::<f64>().ok())
                                    .unwrap_or(f64::INFINITY)
                            };
                            idx(ba).total_cmp(&idx(bb))
                        })
                        .then_with(|| ba.title.to_lowercase().cmp(&bb.title.to_lowercase())),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => ba.title.to_lowercase().cmp(&bb.title.to_lowercase()),
                }
            }),
            3 => self.matches.sort_by_cached_key(|&i| {
                std::cmp::Reverse(
                    lib.books[i]
                        .extra
                        .get("date")
                        .and_then(|v| v.first())
                        .cloned(),
                )
            }),
            _ => (),
        }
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

    fn selected_path(&mut self) -> Option<PathBuf> {
        let lib = self.library.as_ref()?;
        let book = self.book()?;
        let idx = self.format.min(book.formats.len().saturating_sub(1));
        match book.file(&lib.root, book.formats.get(idx)?) {
            Ok(path) => Some(path),
            Err(e) => {
                self.message = e.to_string();
                None
            }
        }
    }

    fn restore_removed(&mut self, id: i64) {
        if let Some(root) = self.root() {
            self.run("Restoring book…", move || {
                calibre_catalogue::restore_book(&root, id).map_err(|e| e.to_string())?;
                Ok(Update::Catalogue(
                    Library::open(&root)?,
                    "Book restored".into(),
                ))
            })
        }
    }

    fn attach_format(&mut self, tx: &mut Tx) {
        let (Some(root), Some(id)) = (self.root(), self.selected) else {
            return;
        };
        tx.open_file(
            dialog("Add another format to this book"),
            move |state: &mut State, answer, _| {
                if let Some(path) = state.picked(answer) {
                    if state.root().as_deref() != Some(root.as_path()) {
                        return;
                    }
                    let existing = path.extension().and_then(|s| s.to_str()).and_then(|ext| {
                        state
                            .library
                            .as_ref()?
                            .books
                            .iter()
                            .find(|b| b.id == id)?
                            .formats
                            .iter()
                            .find(|f| f.name.eq_ignore_ascii_case(ext))
                    });
                    if let Some(f) = existing {
                        state.format_change = Some(attachments::FormatChange::Replace {
                            root: root.clone(),
                            id,
                            fmt: f.name.clone(),
                            file: path,
                        });
                    } else {
                        state.run("Adding format…", move || {
                            calibre_catalogue::attach_format(&root, id, &path, false)
                                .map_err(|e| e.to_string())?;
                            Ok(Update::Catalogue(
                                Library::open(&root)?,
                                "Format added".into(),
                            ))
                        });
                    }
                }
            },
        );
    }
    fn save_to_disk(&mut self, tx: &mut Tx) {
        let (Some(root), Some(book)) = (self.root(), self.book().cloned()) else {
            return;
        };
        tx.open_folder(
            dialog("Choose a folder for this book and its companion files"),
            move |s: &mut State, answer, _| {
                if let Some(out) = s.picked(answer) {
                    s.run("Saving book…", move || {
                        let options = calibre_catalogue::export::Options::desktop();
                        options
                            .save_book(&root, &book, &out)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Notice(format!(
                            "Saved {} to {}",
                            book.title,
                            out.display()
                        )))
                    });
                }
            },
        );
    }

    fn export_copy(&mut self, tx: &mut Tx) {
        let (Some(root), Some(id), Some(src)) =
            (self.root(), self.book().map(|b| b.id), self.selected_path())
        else {
            return;
        };
        let options = FileDialogOptions {
            file_name: src.file_name().map(|s| s.to_string_lossy().into_owned()),
            ..dialog("Save a copy of the selected format")
        };
        tx.save_file(options, move |s: &mut State, answer, _| {
            if let Some(out) = s.picked(answer) {
                s.run("Saving a copy…", move || {
                    actions::export_copy(&root, id, &src, &out)?;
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
            calibre_catalogue::remove(&root, id).map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                Library::open(&root)?,
                "Book removed".into(),
            ))
        });
    }

    fn attach_conversion(&mut self, ext: &'static str) {
        let (Some(root), Some(id), Some(source)) =
            (self.root(), self.selected, self.selected_path())
        else {
            return;
        };
        self.conversion_editor = None;
        self.epub_editor = None;
        self.kepub_editor = None;
        self.conversion_visible = false;
        self.run("Converting for the library…", move || {
            let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let out = temp.path().join(format!("book.{ext}"));
            calibre_catalogue::conversion::convert(&root, id, &source, &out)
                .map_err(|e| e.to_string())?;
            calibre_catalogue::attach_format(&root, id, &out, false).map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                Library::open(&root)?,
                format!("Added {} to this book", ext.to_uppercase()),
            ))
        });
    }
    fn convert(&mut self, tx: &mut Tx) {
        let (Some(root), Some(id), Some(src)) = (self.root(), self.selected, self.selected_path())
        else {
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
                    actions::convert(&root, id, &src, &out)?;
                    Ok(Update::Notice(format!("Saved {}", out.display())))
                });
            }
        });
    }
    fn view_book(&mut self) {
        let (Some(root), Some(src)) = (self.root(), self.selected_path()) else {
            return;
        };
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "book".into());
        match actions::open_with_system(&root, &src) {
            Ok(()) => self.message = format!("Opened {name} in default reader app."),
            Err(e) => self.message = e,
        }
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
            s.devices.waker = Some(w.clone());
            s.init_device_connections();
            s.job.set_waker(w.clone());
            s.images = Some(rune::ImageCache::new(w));
            s.load_cover();
        }),
        poll: Some(|s: &mut State, _, _| {
            let wireless_changed = s.poll_devices();
            let Some(res) = s.job.take() else {
                return wireless_changed;
            };
            s.busy = false;
            match res {
                Ok(Update::Duplicates(lib, batch)) => {
                    s.set_library(lib);
                    s.message = batch.summary();
                    s.duplicate_review = (!batch.pending.is_empty()).then_some(batch);
                }
                Ok(Update::Catalogue(lib, message)) => {
                    s.set_library(lib);
                    s.message = message;
                }
                Ok(Update::LibraryCheck(report)) => {
                    let count: usize = report.values().map(Vec::len).sum();
                    s.message = if count == 0 {
                        "No problems found in library files".into()
                    } else {
                        format!("Found {count} library file issue(s)")
                    };
                    s.tools.check_report = Some(report);
                }
                Ok(Update::DeviceConverted(library, job)) => s.device_converted(library, job),
                Ok(Update::Xteink(response)) => s.apply_xteink(response),
                Ok(Update::Kobo(path, books)) => s.set_kobo_source(path, books),
                Ok(Update::Mtp(response)) => s.apply_mtp(response),
                Ok(Update::Folder(dir, books, model, msg)) => {
                    s.devices.mounted_selected = None;
                    s.devices.model = model;
                    s.devices.folder = Some(dir);
                    s.devices.books = books;
                    s.message = msg;
                }
                Ok(Update::FullText(results)) => s.text_results(results),
                Ok(Update::Lookup(book_id, query, result)) => {
                    s.received_lookup(book_id, query, result)
                }
                Ok(Update::Repair(path, result)) => s.received_repair(path, result),
                Ok(Update::Attachments(root, id, entries)) => {
                    s.attachment_result(&root, id, entries)
                }
                Ok(Update::Notice(m)) | Err(m) => s.message = m,
            }
            true
        }),
        ..AppSpec::new("Calibre · Library", (1180.0, 760.0), State::init, ui::view)
    };
    rune::App::new(spec).run();
}
