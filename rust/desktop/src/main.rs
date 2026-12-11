#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#![forbid(unsafe_code)]
mod actions;
mod annotations;
mod attachments;
mod bulk_edit;
mod conversion_settings;
mod cover;
mod device;
mod duplicates;
mod export_settings;
mod full_text;
mod metadata;
mod prefs_ui;
mod protected;
#[cfg(test)]
mod tests;
mod theme;
mod tools;
mod ui;

use actions::Result;
use bindery_catalogue::library::{Book, Library};
use rune::{AppSpec, FileDialogOptions, Latest, TextEdit, Tx};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const PAGE_SIZE: usize = 40;
enum Update {
    FullText(bindery_catalogue::full_text::Results),
    Annotations(
        Vec<bindery_catalogue::annotations::Annotation>,
        Option<String>,
        bool,
    ),
    Attachments(PathBuf, i64, Vec<bindery_catalogue::data_files::Entry>),
    Duplicates(Library, duplicates::Batch),
    Kobo(PathBuf, Vec<bindery_catalogue::protected::kobo::Book>),
    Repair(PathBuf, Result<Vec<bindery_repair::Preview>>),
    RepairSettingsLoaded(bool),
    RepairKeySaved(bool),
    Xteink(device::xteink::Response),
    XteinkSaved(bindery_devices::xteink::Settings),
    Mtp(device::mtp::Response),
    Folder(
        PathBuf,
        Vec<bindery_devices::DeviceBook>,
        Option<device::Mounted>,
        String,
        theme::StatusLevel,
    ),
    FolderEjected(String),
    Catalogue(Library, String, theme::StatusLevel),
    CreatedEmptyBook(Library, i64),
    LibraryCheck(bindery_catalogue::check::Report),
    DeviceSendPrompt(Box<device::convert::Prompt>),
    DeviceConverted(Library, device::convert::AfterConversion, Option<String>),
    ConversionEditorLoaded(Box<bindery_catalogue::conversion_preferences::Defaults>),
    ConversionSettingsSaved,
    ExportEditorLoaded(export_settings::Loaded),
    PlugboardRulesLoaded(
        PathBuf,
        String,
        String,
        Vec<(String, String)>,
        serde_json::Value,
    ),
    ExportPrefsSaved,
    PlugboardsSaved(Vec<(String, String, usize)>),
    AddingPrefsSaved(bool),
    OutputFormatSaved(String),
    InputOrderSaved(String),
    MetadataPrefsSaved,
    CalibreMigrated(bindery_catalogue::preferences::MigrationReport),
    DriverPrefsSaved,
    KoboCoverSaved,
    KoboEpubLoaded(Box<device::kobo::epub::Editor>),
    KoboEpubSaved,
    KoboVisibilitySaved,
    WirelessStarted(Box<bindery_devices::wireless::Wireless>, bool),
    WirelessStorageCheck(bool),
    WirelessAutostart(bool),
    AutoConvertChanged(bool),
    ReplaceDuplicateFormats(bool),
    BulkSrPreview(Vec<(i64, String, String)>),
    XteinkMatch(Option<i64>),
    FolderFilesFound(PathBuf, Vec<PathBuf>),
    Notice(String, theme::StatusLevel),
    Lookup(i64, metadata::LookupQuery, metadata::Downloaded),
    ExtractedMetadata(i64, String, Box<bindery_formats::BookMetadata>),
    CoverDraftReady(i64, PathBuf, String),
    CoverClipboardReady(rune::ClipboardImage),
    AuthorSortComputed(i64, String),
    TrashLoaded(PathBuf, Vec<(i64, String)>, Vec<i64>),
    PrefsLoaded(Box<prefs_ui::LoadedPrefs>),
}

struct DetailCoverLoaded {
    book_id: i64,
    dims: Option<(u32, u32)>,
    bytes: Option<std::sync::Arc<[u8]>>,
}

struct GridCoversLoaded {
    loaded: Vec<(i64, std::sync::Arc<[u8]>)>,
}

struct RepairCoverLoaded {
    book_id: i64,
    bytes: Option<std::sync::Arc<[u8]>>,
}

fn book_cover_candidate(root: &Path, book: &Book) -> Option<PathBuf> {
    if !book
        .directory
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(root.join(&book.directory).join("cover.jpg"))
}

struct State {
    full_text: Option<full_text::Pane>,
    annotations: Option<annotations::Pane>,
    attachments: Option<attachments::Pane>,
    format_change: Option<attachments::FormatChange>,
    duplicate_review: Option<duplicates::Batch>,
    protected: protected::Pane,
    tools_visible: bool,
    tools: tools::Tools,
    devices: device::Devices,
    images: Option<rune::ImageCache>,
    cover: Option<rune::Image>,
    cover_natural_size: [f32; 2],
    library: Option<Library>,
    selected: Option<i64>,
    selected_books: BTreeSet<i64>,
    last_checked: Option<i64>,
    confirming_removal: bool,
    confirming_bulk_removal: bool,
    confirming_merge: bool,
    bulk_convert_visible: bool,
    saved_searches_open: bool,
    details_description_expanded: bool,
    details_tags_expanded: bool,
    cover_lightbox: bool,
    cover_zoom: rune_kit::ImageZoom,
    tag_split: f32,
    details_split: f32,
    last_window_title: String,
    last_represented_file: Option<PathBuf>,
    last_document_edited: bool,
    last_color_scheme: rune::ColorScheme,
    last_announced_message: String,
    popup_menu: Option<rune::PopupMenuRequest>,
    format: usize,
    conversion_visible: bool,
    conversion_editor: Option<conversion_settings::Editor>,
    export_editor: Option<export_settings::Editor>,
    scratch_edit: TextEdit,
    scratch_date: rune_kit::DateFieldState,
    scratch_number: rune_kit::NumberFieldState,
    scratch_combo: rune_kit::ComboboxState,
    query: TextEdit,
    focused_inputs: BTreeSet<String>,
    order: usize,
    sort_desc: bool,
    sort_select_open: bool,
    book_table: rune_kit::TableState,
    convert_target_combo: rune_kit::ComboboxState,
    bulk_convert_combo: rune_kit::ComboboxState,
    tag_browser_open: bool,
    tag_browser_filter: TextEdit,
    tag_browser_sort_count: bool,
    tag_browser_match_any: bool,
    tag_browser_show_all: BTreeSet<String>,
    tag_filters: BTreeMap<(String, String), bool>,
    tag_browser_expanded: BTreeSet<String>,
    details_visible: bool,
    cover_grid: bool,
    grid_covers: BTreeMap<i64, rune::Image>,
    list_columns: BTreeSet<String>,
    on_device_only: bool,
    shortcuts_open: bool,
    drop_hover_library: bool,
    theme_override: Option<bool>,
    active_virtual_library: Option<String>,
    all_categories: bindery_catalogue::library::Categories,
    scoped_categories: Option<(String, bindery_catalogue::library::Categories)>,
    on_device_book_ids: BTreeSet<i64>,
    pending_edit_book: Option<i64>,
    saving_editor: bool,
    pending_refresh: bool,
    recent_libraries: Vec<PathBuf>,
    editor: Option<metadata::Editor>,
    page: usize,
    matches: Vec<usize>,
    job: Latest<Result<Update>>,
    cover_loader: Latest<DetailCoverLoaded>,
    grid_cover_loader: Latest<GridCoversLoaded>,
    repair_cover_loader: Latest<RepairCoverLoaded>,
    trash_loader: Latest<Result<Update>>,
    prefs_loader: Latest<Result<Update>>,
    busy: bool,
    message: String,
    message_level: theme::StatusLevel,
}

impl Default for State {
    fn default() -> Self {
        Self {
            full_text: None,
            annotations: None,
            attachments: None,
            format_change: None,
            duplicate_review: None,
            protected: Default::default(),
            tools_visible: false,
            tools: Default::default(),
            devices: Default::default(),
            images: None,
            cover: None,
            cover_natural_size: [380.0, 560.0],
            library: None,
            selected: None,
            selected_books: BTreeSet::new(),
            last_checked: None,
            confirming_removal: false,
            confirming_bulk_removal: false,
            confirming_merge: false,
            bulk_convert_visible: false,
            saved_searches_open: false,
            details_description_expanded: false,
            details_tags_expanded: false,
            cover_lightbox: false,
            cover_zoom: rune_kit::ImageZoom::new(),
            tag_split: 0.21,
            details_split: 0.68,
            last_window_title: String::new(),
            last_represented_file: None,
            last_document_edited: false,
            last_color_scheme: rune::ColorScheme::System,
            last_announced_message: String::new(),
            popup_menu: None,
            format: 0,
            conversion_visible: false,
            conversion_editor: None,
            export_editor: None,
            scratch_edit: TextEdit::new(""),
            scratch_date: rune_kit::DateFieldState::empty(),
            scratch_number: rune_kit::NumberFieldState::empty(),
            scratch_combo: rune_kit::ComboboxState::default(),
            query: TextEdit::new(""),
            focused_inputs: BTreeSet::new(),
            order: 0,
            sort_desc: false,
            sort_select_open: false,
            book_table: {
                let mut t = rune_kit::TableState::new().key("book-table");
                t.set_sort("title", rune_kit::SortDir::Ascending);
                t
            },
            convert_target_combo: rune_kit::ComboboxState::default(),
            bulk_convert_combo: rune_kit::ComboboxState::default(),
            tag_browser_open: false,
            tag_browser_filter: TextEdit::new(""),
            tag_browser_sort_count: false,
            tag_browser_match_any: false,
            tag_browser_show_all: BTreeSet::new(),
            tag_filters: BTreeMap::new(),
            tag_browser_expanded: ["authors", "series", "tags", "publisher", "formats"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            details_visible: true,
            cover_grid: false,
            grid_covers: BTreeMap::new(),
            list_columns: ["series", "rating", "format"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            on_device_only: false,
            shortcuts_open: false,
            drop_hover_library: false,
            theme_override: None,
            active_virtual_library: None,
            all_categories: Default::default(),
            scoped_categories: None,
            on_device_book_ids: BTreeSet::new(),
            pending_edit_book: None,
            saving_editor: false,
            pending_refresh: false,
            recent_libraries: Vec::new(),
            editor: None,
            page: 0,
            matches: Vec::new(),
            job: Latest::default(),
            cover_loader: Latest::default(),
            grid_cover_loader: Latest::default(),
            repair_cover_loader: Latest::default(),
            trash_loader: Latest::default(),
            prefs_loader: Latest::default(),
            busy: false,
            message: String::new(),
            message_level: theme::StatusLevel::Info,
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
        state.tools.prefs.output_format = bindery_catalogue::preferences::output_format();
        state.recent_libraries = bindery_catalogue::preferences::recent_libraries();
        let cli_library = parse_library_arg(std::env::args_os().skip(1));
        if let Some(path) = cli_library
            .or_else(|| std::env::var_os("BINDERY_LIBRARY"))
            .or_else(|| bindery_catalogue::preferences::last_library().map(PathBuf::into_os_string))
        {
            match Library::open(Path::new(&path)) {
                Ok(lib) => {
                    let remembered = bindery_catalogue::preferences::remember(&lib.root);
                    state.set_library(lib);
                    if let Err(e) = remembered {
                        state.set_error(format!("Opened library. Could not remember it: {e}"));
                    }
                }
                Err(e) => state.set_error(e),
            }
        }
        state
    }

    pub(crate) fn set_info(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.message_level = theme::StatusLevel::Info;
    }

    pub(crate) fn set_success(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.message_level = theme::StatusLevel::Success;
    }

    pub(crate) fn set_error(&mut self, msg: impl Into<String>) {
        self.message = msg.into();
        self.message_level = theme::StatusLevel::Error;
    }

    pub(crate) fn clear_message(&mut self) {
        self.message.clear();
        self.message_level = theme::StatusLevel::Info;
    }

    pub(crate) fn set_status(&mut self, msg: impl Into<String>, level: theme::StatusLevel) {
        let text = msg.into();
        if text.is_empty() {
            self.clear_message();
        } else {
            self.message = text;
            self.message_level = level;
        }
    }

    pub(crate) fn record_recent_library(&mut self, path: &Path) {
        if let Some(pos) = self.recent_libraries.iter().position(|p| p == path) {
            let item = self.recent_libraries.remove(pos);
            self.recent_libraries.insert(0, item);
        } else {
            self.recent_libraries.insert(0, path.to_path_buf());
        }
    }

    fn set_library(&mut self, lib: Library) {
        let all_indices: Vec<usize> = (0..lib.books.len()).collect();
        let cats = lib.categories(&all_indices);
        let switching_root = self.root().as_deref() != Some(&lib.root);
        let was_saving_editor = std::mem::take(&mut self.saving_editor);
        let preserved_editor = if !switching_root
            && !was_saving_editor
            && self
                .editor
                .as_ref()
                .is_some_and(|e| e.is_dirty() && lib.books.iter().any(|b| b.id == e.book_id))
        {
            self.editor.take()
        } else {
            None
        };
        if switching_root {
            self.full_text = None;
            self.annotations = None;
            self.devices.disconnect();
            self.duplicate_review = None;
            self.protected = Default::default();
            let prefs = std::mem::take(&mut self.tools.prefs);
            self.tools = Default::default();
            self.tools.prefs = prefs;
            self.export_editor = None;
            self.selected = None;
            self.selected_books.clear();
            self.last_checked = None;
            self.confirming_bulk_removal = false;
            self.confirming_merge = false;
            self.bulk_convert_visible = false;
            self.saved_searches_open = false;
            self.details_description_expanded = false;
            self.details_tags_expanded = false;
            self.cover_lightbox = false;
            self.popup_menu = None;
            self.tag_filters.clear();
            self.tag_browser_filter = TextEdit::new("");
            self.tag_browser_show_all.clear();
            self.grid_covers.clear();
            self.cover_loader.cancel();
            self.grid_cover_loader.cancel();
            self.repair_cover_loader.cancel();
            self.trash_loader.cancel();
            self.on_device_only = false;
            self.drop_hover_library = false;
            self.active_virtual_library = None;
            self.pending_edit_book = None;
            self.query = TextEdit::new("");
            self.focused_inputs.clear();
        } else {
            let valid: BTreeSet<i64> = lib.books.iter().map(|b| b.id).collect();
            self.selected_books.retain(|id| valid.contains(id));
            if let Some(vl) = &self.active_virtual_library
                && !lib.virtual_libraries.contains_key(vl)
            {
                self.active_virtual_library = None;
            }
            let valid_custom: BTreeSet<&str> =
                lib.custom_columns.iter().map(|c| c.key.as_str()).collect();
            let valid_editable_custom: BTreeSet<&str> = lib
                .custom_columns
                .iter()
                .filter(|c| c.editable)
                .map(|c| c.key.as_str())
                .collect();
            self.tag_filters.retain(|(field, value), _| {
                if field.starts_with('#') && !valid_custom.contains(field.as_str()) {
                    return false;
                }
                let items: Option<&[(String, usize)]> = match field.as_str() {
                    "authors" => Some(&cats.authors),
                    "series" => Some(&cats.series),
                    "tags" => Some(&cats.tags),
                    "publisher" => Some(&cats.publishers),
                    "formats" => Some(&cats.formats),
                    "languages" => Some(&cats.languages),
                    "rating" => Some(&cats.ratings),
                    k if k.starts_with('#') => cats.custom.get(k).map(Vec::as_slice),
                    _ => None,
                };
                items.is_some_and(|list| list.iter().any(|(v, _)| v == value))
            });
            self.list_columns
                .retain(|k| !k.starts_with('#') || valid_custom.contains(k.as_str()));
            self.tools
                .bulk
                .custom_values
                .retain(|k, _| valid_editable_custom.contains(k.as_str()));
            self.tools
                .bulk
                .custom_dates
                .retain(|k, _| valid_editable_custom.contains(k.as_str()));
            self.tools
                .bulk
                .custom_clears
                .retain(|k| valid_editable_custom.contains(k.as_str()));
            if self.tools.bulk.sr_field.starts_with('#')
                && !valid_custom.contains(self.tools.bulk.sr_field.as_str())
            {
                self.tools.bulk.sr_field = "title".into();
            }
            if self
                .tools
                .bulk
                .sr_dest
                .as_deref()
                .is_some_and(|d| d.starts_with('#') && !valid_custom.contains(d))
            {
                self.tools.bulk.sr_dest = None;
            }
        }
        self.pending_refresh = false;
        self.record_recent_library(&lib.root);
        self.all_categories = cats;
        self.scoped_categories = None;
        self.library = Some(lib);
        self.grid_covers.clear();
        self.library_device_connections();
        self.refresh_on_device_ids();
        self.tools.check_report = None;
        if self.tools_visible {
            self.refresh_trash();
        }
        self.editor = None;
        self.filter();
        if let Some(ed) = preserved_editor {
            self.editor = Some(ed);
        } else if let Some(target_id) = self.pending_edit_book.take()
            && self
                .library
                .as_ref()
                .is_some_and(|l| l.books.iter().any(|b| b.id == target_id))
        {
            self.select(Some(target_id));
            self.edit();
        }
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
        match id {
            Some(bid) => self.book_table.select(format!("book-{bid}")),
            None => self.book_table.clear_selection(),
        }
        self.confirming_removal = false;
        self.details_description_expanded = false;
        self.details_tags_expanded = false;
        self.cover_lightbox = false;
        self.load_cover();
        self.attachments = None;
        self.format_change = None;
        self.format = 0;
        self.conversion_editor = None;
        self.conversion_visible = false;
        self.editor = None;
    }

    pub(crate) fn refresh_grid_covers(&mut self) {
        if !self.cover_grid {
            self.grid_covers.clear();
            self.grid_cover_loader.cancel();
            return;
        }
        let Some(lib) = &self.library else {
            self.grid_covers.clear();
            self.grid_cover_loader.cancel();
            return;
        };
        if self.images.is_none() {
            self.grid_cover_loader.cancel();
            return;
        }
        let mut page_ids = BTreeSet::new();
        let mut requests: Vec<(i64, PathBuf)> = Vec::new();
        for i in self
            .matches
            .iter()
            .copied()
            .skip(self.page * PAGE_SIZE)
            .take(PAGE_SIZE)
        {
            let b = &lib.books[i];
            page_ids.insert(b.id);
            if let Some(path) = book_cover_candidate(&lib.root, b) {
                requests.push((b.id, path));
            }
        }
        self.grid_covers.retain(|id, _| page_ids.contains(id));
        self.grid_cover_loader.request(requests, |items| {
            let loaded = items
                .into_iter()
                .filter_map(|(id, path)| {
                    if !path.is_file() {
                        return None;
                    }
                    let bytes = std::fs::read(&path).ok()?;
                    Some((id, std::sync::Arc::<[u8]>::from(bytes)))
                })
                .collect();
            GridCoversLoaded { loaded }
        });
    }

    pub(crate) fn import_folder_recursive(&mut self, dir: &Path) {
        let dir = dir.to_path_buf();
        self.run("Scanning folder for ebooks…", move || {
            let mut files = Vec::new();
            let mut stack = vec![dir.clone()];
            while let Some(cur) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&cur) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let path = entry.path();
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_dir() {
                        if !entry.file_name().to_string_lossy().starts_with('.') {
                            stack.push(path);
                        }
                    } else if ft.is_file()
                        && let Some(ext) = path.extension().and_then(|e| e.to_str())
                        && bindery_formats::INPUT_FORMATS
                            .iter()
                            .any(|i| i.eq_ignore_ascii_case(ext))
                    {
                        files.push(path);
                    }
                }
            }
            files.sort();
            Ok(Update::FolderFilesFound(dir, files))
        });
    }

    pub(crate) fn poll_job(&mut self, tx: &mut Tx) -> bool {
        let Some(res) = self.job.take() else {
            return false;
        };
        self.busy = false;
        self.apply_update(res, Some(tx));
        true
    }

    pub(crate) fn poll_cover_loaders(&mut self) -> bool {
        let mut changed = false;
        if let Some(loaded) = self.cover_loader.take()
            && self.selected == Some(loaded.book_id)
        {
            self.cover_natural_size = loaded
                .dims
                .map(|(w, h)| [w as f32, h as f32])
                .unwrap_or([380.0, 560.0]);
            self.cover = loaded
                .bytes
                .and_then(|bytes| self.images.as_ref().map(|c| c.load_scaled(bytes, 190., 2.)));
            if let Some(ed) = self.editor.as_mut() {
                ed.sync_loaded_preview(loaded.book_id, &self.cover);
            }
            changed = true;
        }
        if let Some(grid) = self.grid_cover_loader.take() {
            if self.cover_grid {
                let visible: BTreeSet<i64> = self
                    .library
                    .as_ref()
                    .map(|lib| {
                        self.matches
                            .iter()
                            .copied()
                            .skip(self.page * PAGE_SIZE)
                            .take(PAGE_SIZE)
                            .map(|i| lib.books[i].id)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut next = BTreeMap::new();
                if let Some(cache) = &self.images {
                    for (id, bytes) in grid.loaded {
                        if visible.contains(&id) {
                            next.insert(id, cache.load_scaled(bytes, 140., 2.));
                        }
                    }
                }
                self.grid_covers = next;
            } else {
                self.grid_covers.clear();
            }
            changed = true;
        }
        if let Some(loaded) = self.repair_cover_loader.take() {
            let image = loaded
                .bytes
                .and_then(|bytes| self.images.as_ref().map(|c| c.load_scaled(bytes, 128., 2.)));
            if self.tools.set_repair_current_cover(loaded.book_id, image) {
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn flush_pending_refresh(&mut self) -> bool {
        if self.pending_refresh
            && !self.busy
            && !self.editor.as_ref().is_some_and(metadata::Editor::is_dirty)
        {
            self.pending_refresh = false;
            self.refresh();
            return true;
        }
        false
    }

    pub(crate) fn poll_background_loads(&mut self) -> bool {
        let mut changed = self.poll_cover_loaders();
        if let Some(res) = self.trash_loader.take() {
            self.apply_update(res, None);
            changed = true;
        }
        if let Some(res) = self.prefs_loader.take() {
            self.apply_update(res, None);
            changed = true;
        }
        if self.flush_pending_refresh() {
            changed = true;
        }
        changed
    }

    fn apply_update(&mut self, res: Result<Update>, tx: Option<&mut Tx>) {
        match res {
            Ok(Update::Duplicates(lib, batch)) => {
                self.set_library(lib);
                self.set_status(batch.summary(), batch.status_level());
                self.duplicate_review = (!batch.pending.is_empty()).then_some(batch);
            }
            Ok(Update::Catalogue(lib, message, level)) => {
                self.set_library(lib);
                self.set_status(message, level);
            }
            Ok(Update::CreatedEmptyBook(lib, id)) => {
                self.pending_edit_book = Some(id);
                self.set_library(lib);
                self.set_success("Created empty book — edit its metadata and save.");
            }
            Ok(Update::LibraryCheck(report)) => {
                let count: usize = report.values().map(Vec::len).sum();
                if count == 0 {
                    self.set_success("No problems found in library files.");
                } else {
                    self.set_error(format!(
                        "Found {}.",
                        theme::plural(count, "library file issue", "library file issues")
                    ));
                }
                self.tools.check_report = Some(report);
            }
            Ok(Update::DeviceSendPrompt(prompt)) => self.present_conversion_prompt(*prompt),
            Ok(Update::DeviceConverted(library, job, warning)) => {
                self.device_converted(library, job, warning)
            }
            Ok(Update::ConversionEditorLoaded(defaults)) => {
                self.conversion_editor =
                    Some(conversion_settings::Editor::from_defaults(*defaults));
                self.clear_message();
            }
            Ok(Update::ConversionSettingsSaved) => {
                self.conversion_editor = None;
                self.set_success("Saved conversion settings.");
            }
            Ok(Update::ExportEditorLoaded(loaded)) => {
                if self.root().as_deref() == Some(loaded.root()) {
                    self.export_editor = Some(export_settings::Editor::from_loaded(loaded));
                }
                self.clear_message();
            }
            Ok(Update::PlugboardRulesLoaded(root, format, device, rows, expected)) => {
                if let Some(ed) = self.export_editor.as_mut()
                    && ed.root_matches(&root)
                {
                    ed.on_rules_loaded(format, device, rows, expected);
                }
                self.clear_message();
            }
            Ok(Update::ExportPrefsSaved) => {
                self.set_success("Saved export settings.");
            }
            Ok(Update::PlugboardsSaved(existing)) => {
                if let Some(ed) = self.export_editor.as_mut() {
                    ed.on_plugboards_saved(existing);
                }
                self.set_success("Saved the metadata rules for this library.");
            }
            Ok(Update::AddingPrefsSaved(auto_convert)) => {
                self.devices.auto_convert = auto_convert;
                self.tools.prefs.adding_dirty = false;
                if !self.tools.prefs.loaded {
                    self.reload_prefs();
                }
                self.set_success("Saved adding books & device preferences.");
            }
            Ok(Update::OutputFormatSaved(fmt)) => {
                self.tools.prefs.output_format = fmt.clone();
                if !self.tools.prefs.loaded {
                    self.reload_prefs();
                }
                self.set_success(format!("Preferred output format set to {fmt}."));
            }
            Ok(Update::InputOrderSaved(normalized)) => {
                self.tools.prefs.input_order = TextEdit::new(normalized);
                self.tools.prefs.conversion_dirty = false;
                if !self.tools.prefs.loaded {
                    self.reload_prefs();
                }
                self.set_success("Saved preferred input format order.");
            }
            Ok(Update::MetadataPrefsSaved) => {
                self.tools.prefs.metadata_dirty = false;
                if !self.tools.prefs.loaded {
                    self.reload_prefs();
                }
                self.set_success("Saved metadata download preferences.");
            }
            Ok(Update::CalibreMigrated(report)) => {
                let n_files = report.files_migrated.len();
                let n_libs = report.libraries_found.len();
                self.tools.prefs.migrated_libraries = report.libraries_found;
                self.tools.prefs.adding_dirty = false;
                self.tools.prefs.conversion_dirty = false;
                self.tools.prefs.metadata_dirty = false;
                self.tools.prefs.loaded = false;
                self.reload_prefs();
                let msg = match (n_files, n_libs) {
                    (0, 0) => "No Calibre settings files or libraries were found to import.".into(),
                    (0, l) => format!(
                        "Settings already share this folder; found {}.",
                        theme::plural(l, "Calibre library", "Calibre libraries")
                    ),
                    (f, 0) => format!(
                        "Imported {}.",
                        theme::plural(f, "Calibre settings file", "Calibre settings files")
                    ),
                    (f, l) => format!(
                        "Imported {} and found {}.",
                        theme::plural(f, "Calibre settings file", "Calibre settings files"),
                        theme::plural(l, "Calibre library", "Calibre libraries")
                    ),
                };
                if n_files == 0 && n_libs == 0 {
                    self.set_info(msg);
                } else {
                    self.set_success(msg);
                }
            }
            Ok(Update::DriverPrefsSaved) => {
                self.devices.driver_editor = None;
                self.set_success("Saved device driver settings.");
            }
            Ok(Update::KoboCoverSaved) => {
                self.devices.kobo_cover = None;
                self.set_success("Kobo cover settings saved.");
            }
            Ok(Update::KoboEpubLoaded(editor)) => {
                self.devices.kobo_epub = Some(*editor);
                self.clear_message();
            }
            Ok(Update::KoboEpubSaved) => {
                self.devices.kobo_epub = None;
                self.set_success("Kobo EPUB settings saved.");
            }
            Ok(Update::KoboVisibilitySaved) => {
                self.devices.kobo_visibility = None;
                if let Some(path) = self.devices.folder.clone() {
                    self.read_mounted(path, self.devices.model.clone());
                }
            }
            Ok(Update::WirelessStarted(service, autostart)) => {
                self.on_wireless_started(*service, autostart);
            }
            Ok(Update::WirelessStorageCheck(ignore)) => {
                self.devices.ignore_reader_space = ignore;
                self.clear_message();
            }
            Ok(Update::WirelessAutostart(desired)) => self.apply_wireless_autostart(desired),
            Ok(Update::AutoConvertChanged(enabled)) => {
                self.prefs_loader.cancel();
                self.devices.auto_convert = enabled;
                self.tools.prefs.auto_convert = enabled;
                self.clear_message();
            }
            Ok(Update::ReplaceDuplicateFormats(value)) => {
                if let Some(batch) = self.duplicate_review.as_mut() {
                    batch.set_replace(value);
                }
                self.clear_message();
            }
            Ok(Update::BulkSrPreview(rows)) => {
                self.tools.bulk.sr_preview = rows;
                self.clear_message();
            }
            Ok(Update::XteinkMatch(Some(id))) => {
                self.close_devices();
                self.tools_visible = false;
                self.query = TextEdit::new("");
                self.tag_filters.clear();
                self.active_virtual_library = None;
                self.on_device_only = false;
                self.selected = Some(id);
                self.filter();
                self.clear_message();
            }
            Ok(Update::XteinkMatch(None)) => {
                self.set_error("This reader book has no match in the open library.");
            }
            Ok(Update::FolderFilesFound(dir, files)) => {
                if files.is_empty() {
                    self.set_error(format!(
                        "No supported ebook files found in {}.",
                        dir.display()
                    ));
                } else {
                    self.import(files);
                }
            }
            Ok(Update::Xteink(response)) => self.apply_xteink(response),
            Ok(Update::XteinkSaved(settings)) => self.apply_xteink_saved(settings),
            Ok(Update::Kobo(path, books)) => self.set_kobo_source(path, books),
            Ok(Update::Mtp(response)) => self.apply_mtp(response),
            Ok(Update::Folder(dir, books, model, msg, level)) => {
                self.devices.mounted_selected = None;
                self.devices.clear_mounted_editors();
                self.devices.model = model;
                self.devices.folder = Some(dir);
                self.devices.books = books;
                self.sync_on_device_filter();
                self.set_status(msg, level);
            }
            Ok(Update::FolderEjected(msg)) => {
                self.devices.disconnect_folder();
                self.sync_on_device_filter();
                self.set_info(msg);
            }
            Ok(Update::FullText(results)) => self.text_results(results),
            Ok(Update::Annotations(items, notice, clear_draft)) => {
                self.annotations_loaded(items, notice, clear_draft)
            }
            Ok(Update::Lookup(book_id, query, result)) => {
                self.received_lookup(book_id, query, result)
            }
            Ok(Update::ExtractedMetadata(book_id, fmt_name, meta)) => {
                self.apply_extracted_metadata(book_id, fmt_name, *meta)
            }
            Ok(Update::CoverDraftReady(book_id, path, msg)) => {
                self.apply_cover_draft(book_id, path, msg)
            }
            Ok(Update::CoverClipboardReady(clip_img)) => {
                if let Some(tx) = tx {
                    tx.copy_rich(rune::ClipboardContent::default().with_image(clip_img));
                    self.set_success("Copied cover image to clipboard.");
                }
            }
            Ok(Update::AuthorSortComputed(book_id, sort)) => self.apply_author_sort(book_id, sort),
            Ok(Update::TrashLoaded(root, formats, ids)) => {
                if self.root().as_deref() == Some(root.as_path()) {
                    self.tools.set_trash(formats, ids);
                }
            }
            Ok(Update::PrefsLoaded(loaded)) => {
                if !loaded.recent_libraries.is_empty() {
                    self.recent_libraries = loaded.recent_libraries.clone();
                }
                self.tools.prefs.apply_loaded(*loaded);
                if !self.tools.prefs.adding_dirty {
                    self.devices.auto_convert = self.tools.prefs.auto_convert;
                }
            }
            Ok(Update::Repair(path, result)) => self.received_repair(path, result),
            Ok(Update::RepairSettingsLoaded(configured)) => {
                self.on_repair_settings_loaded(configured)
            }
            Ok(Update::RepairKeySaved(cleared)) => self.on_repair_key_saved(cleared),
            Ok(Update::Attachments(root, id, entries)) => {
                self.attachment_result(&root, id, entries)
            }
            Ok(Update::Notice(m, level)) => self.set_status(m, level),
            Err(m) => {
                self.saving_editor = false;
                self.pending_edit_book = None;
                self.set_error(m);
            }
        }
    }

    fn load_cover(&mut self) {
        self.cover_natural_size = [380.0, 560.0];
        let Some((book_id, path)) = self
            .library
            .as_ref()
            .zip(self.book())
            .and_then(|(lib, book)| Some((book.id, book_cover_candidate(&lib.root, book)?)))
        else {
            self.cover = None;
            self.cover_loader.cancel();
            return;
        };
        self.cover = None;
        if self.images.is_none() {
            self.cover_loader.cancel();
            return;
        }
        self.cover_loader
            .request((book_id, path), |(book_id, path)| {
                if !path.is_file() {
                    return DetailCoverLoaded {
                        book_id,
                        dims: None,
                        bytes: None,
                    };
                }
                let dims = cover::dimensions(&path)
                    .ok()
                    .filter(|&(w, h)| w > 0 && h > 0);
                let bytes = std::fs::read(&path).ok().map(std::sync::Arc::<[u8]>::from);
                DetailCoverLoaded {
                    book_id,
                    dims,
                    bytes,
                }
            });
    }

    pub(crate) fn can_leave_editor(&mut self) -> bool {
        if let Some(ed) = self.editor.as_mut()
            && ed.is_dirty()
            && !ed.confirm_discard
        {
            ed.confirm_discard = true;
            return false;
        }
        true
    }

    pub(crate) fn close_devices(&mut self) {
        self.devices.visible = false;
        self.devices.clear_conversion();
    }

    pub(crate) fn open_external_files(&mut self, files: &[PathBuf]) {
        if self.library.is_some() && !self.busy && !files.is_empty() && self.can_leave_editor() {
            self.editor = None;
            self.focused_inputs.clear();
            self.import(files.to_vec());
        }
    }

    pub(crate) fn leave_transient_screens(&mut self) {
        self.full_text = None;
        self.annotations = None;
        self.attachments = None;
        self.export_editor = None;
        self.duplicate_review = None;
        self.protected = Default::default();
        self.editor = None;
        self.cover_lightbox = false;
        self.popup_menu = None;
        self.focused_inputs.clear();
    }

    pub(crate) fn virtual_library_indices(&self) -> Vec<usize> {
        let Some(lib) = &self.library else {
            return Vec::new();
        };
        if let Some(vl_name) = &self.active_virtual_library
            && let Some(expr) = lib.virtual_libraries.get(vl_name)
        {
            let vl_query = lib.search(expr);
            return lib
                .books
                .iter()
                .enumerate()
                .filter(|(_, b)| vl_query.matches(b))
                .map(|(i, _)| i)
                .collect();
        }
        (0..lib.books.len()).collect()
    }

    pub(crate) fn toggle_tag_filter(&mut self, field: &str, value: &str) {
        let key = (field.to_owned(), value.to_owned());
        match self.tag_filters.get(&key).copied() {
            None => {
                self.tag_filters.insert(key, true);
            }
            Some(true) => {
                self.tag_filters.insert(key, false);
            }
            Some(false) => {
                self.tag_filters.remove(&key);
            }
        }
        self.filter();
    }

    pub(crate) fn toggle_book_checked(&mut self, id: i64) {
        if !self.selected_books.remove(&id) {
            self.selected_books.insert(id);
        }
        self.last_checked = Some(id);
        self.confirming_bulk_removal = false;
        self.confirming_merge = false;
        self.bulk_convert_visible = false;
    }

    pub(crate) fn select_range_checked(&mut self, target_id: i64) {
        let Some(lib) = &self.library else { return };
        let anchor_id = self.last_checked.or(self.selected).unwrap_or(target_id);
        let a = self
            .matches
            .iter()
            .position(|&i| lib.books[i].id == anchor_id);
        let b = self
            .matches
            .iter()
            .position(|&i| lib.books[i].id == target_id);
        if let (Some(i0), Some(i1)) = (a, b) {
            let (lo, hi) = if i0 <= i1 { (i0, i1) } else { (i1, i0) };
            for &idx in &self.matches[lo..=hi] {
                self.selected_books.insert(lib.books[idx].id);
            }
        } else {
            self.selected_books.insert(target_id);
        }
        self.last_checked = Some(target_id);
        self.confirming_bulk_removal = false;
        self.confirming_merge = false;
        self.bulk_convert_visible = false;
    }

    pub(crate) fn select_all_matching(&mut self) {
        let Some(lib) = &self.library else { return };
        self.selected_books = self.matches.iter().map(|&i| lib.books[i].id).collect();
        self.confirming_bulk_removal = false;
        self.confirming_merge = false;
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selected_books.clear();
        self.last_checked = None;
        self.confirming_bulk_removal = false;
        self.confirming_merge = false;
        self.bulk_convert_visible = false;
    }

    pub(crate) fn filter_by_field(&mut self, field: &str, value: &str) {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        self.query = TextEdit::new(format!("{field}:\"={escaped}\""));
        self.page = 0;
        self.filter();
    }

    pub(crate) fn add_empty_book(&mut self) {
        let Some(root) = self.root() else { return };
        self.run("Creating empty book entry…", move || {
            let id = bindery_catalogue::add_checked(
                &root,
                None,
                &bindery_catalogue::Import::default(),
                true,
            )
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Could not create empty book entry.".to_string())?;
            Ok(Update::CreatedEmptyBook(Library::open(&root)?, id))
        });
    }

    pub(crate) fn merge_target_id(&self) -> Option<i64> {
        if self.selected_books.len() < 2 {
            return None;
        }
        if let Some(sel) = self.selected
            && self.selected_books.contains(&sel)
        {
            return Some(sel);
        }
        if let Some(lib) = &self.library
            && let Some(&idx) = self
                .matches
                .iter()
                .find(|&&i| self.selected_books.contains(&lib.books[i].id))
        {
            return Some(lib.books[idx].id);
        }
        self.selected_books.iter().next().copied()
    }

    pub(crate) fn merge_selected_books(&mut self, delete_others: bool) {
        let (Some(root), Some(target_id)) = (self.root(), self.merge_target_id()) else {
            return;
        };
        let sources: Vec<i64> = self
            .selected_books
            .iter()
            .copied()
            .filter(|&id| id != target_id)
            .collect();
        if sources.is_empty() {
            return;
        }
        self.confirming_merge = false;
        self.selected_books.clear();
        self.run("Merging book records…", move || {
            let rep =
                bindery_catalogue::bulk::merge_books(&root, target_id, &sources, delete_others)
                    .map_err(|e| e.to_string())?;
            let msg = if delete_others {
                format!(
                    "Merged {} ({} added, {} moved to library trash).",
                    theme::plural(rep.merged_books, "book", "books"),
                    theme::plural(rep.added_formats, "format", "formats"),
                    rep.removed_books
                )
            } else {
                format!(
                    "Merged {} ({} added; source records kept).",
                    theme::plural(rep.merged_books, "book", "books"),
                    theme::plural(rep.added_formats, "format", "formats")
                )
            };
            Ok(Update::Catalogue(
                Library::open(&root)?,
                msg,
                theme::StatusLevel::Success,
            ))
        });
    }

    pub(crate) fn open_book_folder(&mut self, tx: &mut Tx) {
        let (Some(root), Some(book)) = (self.root(), self.book()) else {
            return;
        };
        let dir = root.join(&book.directory);
        let title = book.title.clone();
        match actions::open_folder_with_system(&root, &dir, tx) {
            Ok(()) => self.set_success(format!("Revealed folder for “{title}”.")),
            Err(e) => self.set_error(e),
        }
    }

    pub(crate) fn open_cover_lightbox(&mut self) {
        self.cover_zoom.reset();
        self.cover_lightbox = true;
    }

    pub(crate) fn cycle_theme(&mut self, tx: &mut Tx) {
        self.theme_override = match self.theme_override {
            None => Some(false),
            Some(false) => Some(true),
            Some(true) => None,
        };
        self.sync_window(tx);
    }

    pub(crate) fn copy_book_metadata(&mut self, tx: &mut Tx) {
        let Some(book) = self.book() else { return };
        let mut lines = vec![format!("Title: {}", book.title)];
        if !book.authors.is_empty() {
            lines.push(format!("Authors: {}", book.authors.join(" & ")));
        }
        if let Some(series) = &book.series {
            lines.push(format!("Series: {series}"));
        }
        if let Some(pub_name) = book.extra.get("publisher").and_then(|v| v.first()) {
            lines.push(format!("Publisher: {pub_name}"));
        }
        if let Some(pd) = book
            .extra
            .get("pubdate")
            .and_then(|v| v.first())
            .map(|s| bindery_catalogue::display_date(s))
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("Published: {pd}"));
        }
        if let Some(ids) = book.extra.get("identifiers").filter(|v| !v.is_empty()) {
            lines.push(format!("Identifiers: {}", ids.join(", ")));
        }
        if !book.tags.is_empty() {
            lines.push(format!("Tags: {}", book.tags.join(", ")));
        }
        if let Some(comments) = book
            .extra
            .get("comments")
            .and_then(|v| v.first())
            .map(|raw| ui::strip_html_description(raw))
            .filter(|s| !s.is_empty())
        {
            lines.push(String::new());
            lines.push(comments);
        }
        let title = book.title.clone();
        tx.copy(lines.join("\n"));
        self.set_success(format!("Copied metadata for “{title}” to clipboard."));
    }

    pub(crate) fn drag_item_for_book(&self, id: i64) -> Option<rune::DragItem> {
        let lib = self.library.as_ref()?;
        let mut item = rune::DragItem::new();
        let ids: Vec<i64> = if self.selected_books.contains(&id) && self.selected_books.len() > 1 {
            self.selected_books.iter().copied().collect()
        } else {
            vec![id]
        };
        let mut titles = Vec::new();
        for bid in ids {
            let Some(book) = lib.books.iter().find(|b| b.id == bid) else {
                continue;
            };
            let preferred = book
                .formats
                .first()
                .and_then(|f| book.file(&lib.root, f).ok())
                .filter(|p| p.is_file());
            if let Some(path) = preferred {
                item = item.file(path);
                titles.push(book.title.as_str());
            }
        }
        if item.is_empty() {
            return None;
        }
        if !titles.is_empty() {
            item = item.text(titles.join("\n"));
        }
        Some(item)
    }

    pub(crate) fn sync_window(&mut self, tx: &mut Tx) {
        let title = match &self.library {
            Some(lib) => {
                let name = lib
                    .root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Library".into());
                format!("Bindery · {name}")
            }
            None => "Bindery · Library".into(),
        };
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            tx.set_title(title);
        }
        let represented = self.root();
        if represented != self.last_represented_file {
            self.last_represented_file = represented.clone();
            tx.set_represented_file(represented);
        }
        let edited = self.editor.as_ref().is_some_and(|e| e.is_dirty());
        if edited != self.last_document_edited {
            self.last_document_edited = edited;
            tx.set_document_edited(edited);
        }
        let scheme = match self.theme_override {
            None => rune::ColorScheme::System,
            Some(false) => rune::ColorScheme::Light,
            Some(true) => rune::ColorScheme::Dark,
        };
        if scheme != self.last_color_scheme {
            self.last_color_scheme = scheme;
            tx.set_color_scheme(scheme);
        }
        if !self.message.is_empty() && self.message != self.last_announced_message {
            self.last_announced_message = self.message.clone();
            let region = if !self.busy && self.message_level == theme::StatusLevel::Error {
                rune::LiveRegion::Assertive
            } else {
                rune::LiveRegion::Polite
            };
            tx.announce(&self.message, region);
        }
    }

    pub(crate) fn embed_metadata_for(&mut self, ids: Vec<i64>) {
        let Some(root) = self.root() else { return };
        if ids.is_empty() {
            return;
        }
        self.run(
            "Embedding metadata and cover into book files…",
            move || {
                let rep = bindery_catalogue::bulk::embed_metadata(&root, &ids)
                    .map_err(|e| e.to_string())?;
                let (msg, level) = if rep.errors.is_empty() {
                    (
                        format!(
                            "Embedded metadata into {} ({} skipped).",
                            theme::plural(rep.updated_formats, "format", "formats"),
                            rep.skipped_formats
                        ),
                        theme::StatusLevel::Success,
                    )
                } else {
                    (
                        format!(
                            "Embedded {} with {}: {}",
                            theme::plural(rep.updated_formats, "format", "formats"),
                            theme::plural(rep.errors.len(), "error", "errors"),
                            rep.errors.join("; ")
                        ),
                        theme::StatusLevel::Error,
                    )
                };
                Ok(Update::Catalogue(Library::open(&root)?, msg, level))
            },
        );
    }

    pub(crate) fn copy_books_to_library(&mut self, tx: &mut Tx, ids: Vec<i64>, delete_after: bool) {
        let Some(src_root) = self.root() else { return };
        if ids.is_empty() {
            return;
        }
        let title = if delete_after {
            "Choose destination library (move books)"
        } else {
            "Choose destination library (copy books)"
        };
        tx.open_folder(dialog(title), move |s: &mut State, answer, _| {
            if let Some(dst_root) = s.picked(answer) {
                let src = src_root.clone();
                let ids = ids.clone();
                s.run(
                    if delete_after {
                        "Moving books to destination library…"
                    } else {
                        "Copying books to destination library…"
                    },
                    move || {
                        let rep = bindery_catalogue::bulk::copy_to_library(
                            &src,
                            &dst_root,
                            &ids,
                            delete_after,
                        )
                        .map_err(|e| e.to_string())?;
                        let mut msg = format!(
                            "Copied {} to {}.",
                            theme::plural(rep.copied_books, "book", "books"),
                            dst_root.display()
                        );
                        if delete_after {
                            msg.push_str(&format!(
                                " Moved {} to the source library’s trash.",
                                theme::plural(rep.deleted_books, "book", "books")
                            ));
                        }
                        let level = if rep.errors.is_empty() {
                            theme::StatusLevel::Success
                        } else {
                            msg.push('\n');
                            msg.push_str(&rep.errors.join("\n"));
                            theme::StatusLevel::Error
                        };
                        if delete_after {
                            Ok(Update::Catalogue(Library::open(&src)?, msg, level))
                        } else {
                            Ok(Update::Notice(msg, level))
                        }
                    },
                );
            }
        });
    }

    pub(crate) fn sort_col_id(order: usize) -> &'static str {
        match order {
            0 => "title",
            1 => "author",
            2 => "series",
            3 => "date",
            4 => "rating",
            5 => "format",
            _ => "title",
        }
    }

    pub(crate) fn sync_book_table_sort(&mut self) {
        self.book_table.set_sort(
            Self::sort_col_id(self.order),
            if self.sort_desc {
                rune_kit::SortDir::Descending
            } else {
                rune_kit::SortDir::Ascending
            },
        );
    }

    pub(crate) fn set_sort(&mut self, column: usize, desc: bool) {
        self.order = column;
        self.sort_desc = desc;
        self.sync_book_table_sort();
        self.filter();
    }

    pub(crate) fn set_input_focus(&mut self, key: &str, focused: bool) {
        if focused {
            self.focused_inputs.insert(key.to_owned());
        } else {
            self.focused_inputs.remove(key);
        }
    }

    pub(crate) fn has_focused_library_input(&self) -> bool {
        self.focused_inputs.iter().any(|k| match k.as_str() {
            "search" => true,
            "tb-filter" => self.tag_browser_open,
            "data-name" => self.attachments.is_some() && self.details_visible,
            "convert-target" => self.conversion_visible && self.details_visible,
            "bulk-convert-target" => self.bulk_convert_visible && !self.selected_books.is_empty(),
            key if key.starts_with("conv-") => {
                self.conversion_visible && self.conversion_editor.is_some() && self.details_visible
            }
            _ => false,
        })
    }

    pub(crate) fn all_categories(&self) -> &bindery_catalogue::library::Categories {
        &self.all_categories
    }

    pub(crate) fn completion_values(&self, field: &str) -> Vec<String> {
        let cats = self.all_categories();
        match field {
            "authors" => cats.authors.iter().map(|(k, _)| k.clone()).collect(),
            "series" => cats.series.iter().map(|(k, _)| k.clone()).collect(),
            "tags" => cats.tags.iter().map(|(k, _)| k.clone()).collect(),
            "publisher" => cats.publishers.iter().map(|(k, _)| k.clone()).collect(),
            "languages" => cats.languages.iter().map(|(k, _)| k.clone()).collect(),
            k if k.starts_with('#') => cats
                .custom
                .get(k)
                .map(|v| v.iter().map(|(name, _)| name.clone()).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn scoped_categories(&self) -> &bindery_catalogue::library::Categories {
        if let (Some(vl), Some((cached_vl, cats))) =
            (&self.active_virtual_library, &self.scoped_categories)
            && vl == cached_vl
        {
            return cats;
        }
        &self.all_categories
    }

    pub(crate) fn refresh_on_device_ids(&mut self) {
        self.on_device_book_ids.clear();
        if !self.devices.is_connected() {
            return;
        }
        if let Some(lib) = &self.library {
            for book in &lib.books {
                if self.devices.book_on_device(book) {
                    self.on_device_book_ids.insert(book.id);
                }
            }
        }
    }

    pub(crate) fn sync_on_device_filter(&mut self) {
        self.refresh_on_device_ids();
        if self.on_device_only {
            if !self.devices.is_connected() {
                self.on_device_only = false;
            }
            self.filter();
        }
    }

    pub(crate) fn step_selection(&mut self, delta: isize) {
        let Some(lib) = &self.library else { return };
        if self.matches.is_empty() {
            return;
        }
        let current_pos = self
            .selected
            .and_then(|id| self.matches.iter().position(|&i| lib.books[i].id == id))
            .unwrap_or(0);
        let next_pos =
            (current_pos as isize + delta).clamp(0, (self.matches.len() - 1) as isize) as usize;
        let next_id = lib.books[self.matches[next_pos]].id;
        let prev_page = self.page;
        self.page = next_pos / PAGE_SIZE;
        self.select(Some(next_id));
        if self.page != prev_page {
            self.refresh_grid_covers();
        }
    }

    fn filter(&mut self) {
        let Some(lib) = &self.library else { return };
        let base = self.virtual_library_indices();
        if let Some(vl) = &self.active_virtual_library {
            if self.scoped_categories.as_ref().is_none_or(|(k, _)| k != vl) {
                self.scoped_categories = Some((vl.clone(), lib.categories(&base)));
            }
        } else {
            self.scoped_categories = None;
        }
        let user_query = lib.search(&self.query.text);
        let mut include_queries = Vec::new();
        let mut exclude_queries = Vec::new();
        for ((field, value), &include) in &self.tag_filters {
            let custom_kind = if field.starts_with('#') {
                lib.custom_columns
                    .iter()
                    .find(|c| c.key == *field)
                    .map(|c| c.kind.as_str())
            } else {
                None
            };
            let expr = if field == "rating" {
                format!("rating:={value}")
            } else if custom_kind == Some("bool") {
                match value.as_str() {
                    "1" | "true" | "True" => format!("{field}:yes"),
                    "0" | "false" | "False" => format!("{field}:no"),
                    _ => format!("{field}:blank"),
                }
            } else if custom_kind == Some("rating") {
                match value.parse::<f64>() {
                    Ok(n) if n.is_finite() => {
                        let stars = n / 2.0;
                        if stars.fract() == 0.0 {
                            format!("{field}:={}", stars as i64)
                        } else {
                            format!("{field}:={stars}")
                        }
                    }
                    _ => format!("{field}:={value}"),
                }
            } else if custom_kind == Some("datetime") {
                let date = bindery_catalogue::display_date(value);
                if date.is_empty() {
                    format!("{field}:false")
                } else {
                    format!("{field}:={date}")
                }
            } else {
                let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
                format!("{field}:\"={escaped}\"")
            };
            if include {
                include_queries.push(lib.search(&expr));
            } else {
                exclude_queries.push(lib.search(&format!("not ({expr})")));
            }
        }
        let match_any = self.tag_browser_match_any;
        let on_device_filter = self.on_device_only && self.devices.is_connected();

        self.matches = base
            .into_iter()
            .filter(|&i| {
                let b = &lib.books[i];
                let inc_ok = if include_queries.is_empty() {
                    true
                } else if match_any {
                    include_queries.iter().any(|q| q.matches(b))
                } else {
                    include_queries.iter().all(|q| q.matches(b))
                };
                user_query.matches(b)
                    && inc_ok
                    && exclude_queries.iter().all(|q| q.matches(b))
                    && (!on_device_filter || self.on_device_book_ids.contains(&b.id))
            })
            .collect();
        match self.order {
            0 => self.matches.sort_by_cached_key(|&i| {
                lib.books[i]
                    .extra
                    .get("title_sort")
                    .and_then(|v| v.first())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_else(|| lib.books[i].title.to_lowercase())
            }),
            1 => self.matches.sort_by_cached_key(|&i| {
                lib.books[i]
                    .extra
                    .get("author_sort")
                    .and_then(|v| v.first())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_lowercase())
                    .unwrap_or_else(|| lib.books[i].authors.join(" & ").to_lowercase())
            }),
            2 => self.matches.sort_by(|&a, &b| {
                let (ba, bb) = (&lib.books[a], &lib.books[b]);
                let series_key = |book: &Book, name: &str| {
                    book.extra
                        .get("series_sort")
                        .and_then(|v| v.first())
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.to_lowercase())
                        .unwrap_or_else(|| name.to_lowercase())
                };
                match (&ba.series, &bb.series) {
                    (Some(sa), Some(sb)) => series_key(ba, sa)
                        .cmp(&series_key(bb, sb))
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
                lib.books[i]
                    .extra
                    .get("date")
                    .and_then(|v| v.first())
                    .cloned()
            }),
            4 => self.matches.sort_by(|&a, &b| {
                let rate = |book: &Book| {
                    book.extra
                        .get("rating")
                        .and_then(|v| v.first())
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0)
                };
                rate(&lib.books[a])
                    .total_cmp(&rate(&lib.books[b]))
                    .then_with(|| {
                        lib.books[a]
                            .title
                            .to_lowercase()
                            .cmp(&lib.books[b].title.to_lowercase())
                    })
            }),
            5 => self.matches.sort_by_cached_key(|&i| {
                lib.books[i]
                    .formats
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
                    .to_lowercase()
            }),
            _ => (),
        }
        if self.sort_desc {
            self.matches.reverse();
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
        self.refresh_grid_covers();
    }

    fn change_page(&mut self, next: usize) {
        let Some(lib) = &self.library else { return };
        if let Some(&index) = self.matches.get(next * PAGE_SIZE) {
            self.page = next;
            self.select(Some(lib.books[index].id));
            self.refresh_grid_covers();
        }
    }

    fn run(&mut self, label: &str, task: impl FnOnce() -> Result<Update> + Send + 'static) {
        if self.busy {
            return;
        }
        self.set_info(label);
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
                self.set_error(e.to_string());
                None
            }
        }
    }

    pub(crate) fn open_library_path(&mut self, path: PathBuf, create: bool) {
        self.run("Opening library…", move || {
            let lib = if create {
                actions::create(&path)?
            } else {
                Library::open(&path)?
            };
            let (message, level) = match bindery_catalogue::preferences::remember(&lib.root) {
                Ok(()) => (String::new(), theme::StatusLevel::Info),
                Err(e) => (
                    format!("Opened library. Could not remember it: {e}"),
                    theme::StatusLevel::Error,
                ),
            };
            Ok(Update::Catalogue(lib, message, level))
        });
    }

    fn open(tx: &mut Tx, create: bool) {
        let title = if create {
            "Choose an empty folder for the new library"
        } else {
            "Open a library"
        };
        tx.open_folder(dialog(title), move |s: &mut State, answer, _| {
            if let Some(path) = s.picked(answer) {
                s.open_library_path(path, create);
            }
        });
    }

    fn refresh(&mut self) {
        if let Some(path) = self.root() {
            self.run("Refreshing library…", move || {
                Ok(Update::Catalogue(
                    Library::open(&path)?,
                    String::new(),
                    theme::StatusLevel::Info,
                ))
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
                self.set_error(e.to_string());
                None
            }
        }
    }

    fn restore_removed(&mut self, id: i64) {
        if let Some(root) = self.root() {
            self.run("Restoring book…", move || {
                bindery_catalogue::restore_book(&root, id).map_err(|e| e.to_string())?;
                Ok(Update::Catalogue(
                    Library::open(&root)?,
                    "Book restored.".into(),
                    theme::StatusLevel::Success,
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
                            bindery_catalogue::attach_format(&root, id, &path, false)
                                .map_err(|e| e.to_string())?;
                            Ok(Update::Catalogue(
                                Library::open(&root)?,
                                "Format added.".into(),
                                theme::StatusLevel::Success,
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
                        let options = bindery_catalogue::export::Options::desktop();
                        options
                            .save_book(&root, &book, &out)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Notice(
                            format!("Saved “{}” to {}.", book.title, out.display()),
                            theme::StatusLevel::Success,
                        ))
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
                    Ok(Update::Notice(
                        format!("Saved {}.", out.display()),
                        theme::StatusLevel::Success,
                    ))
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
            bindery_catalogue::remove(&root, id).map_err(|e| e.to_string())?;
            Ok(Update::Catalogue(
                Library::open(&root)?,
                "Moved book to library trash.".into(),
                theme::StatusLevel::Success,
            ))
        });
    }

    pub(crate) fn bulk_remove_selected(&mut self) {
        if !self.confirming_bulk_removal {
            return;
        }
        let Some(root) = self.root() else { return };
        let ids: Vec<i64> = self.selected_books.iter().copied().collect();
        if ids.is_empty() {
            return;
        }
        self.confirming_bulk_removal = false;
        self.selected_books.clear();
        self.run("Removing selected books…", move || {
            let mut removed = 0usize;
            let mut errors = Vec::new();
            for id in ids {
                match bindery_catalogue::remove(&root, id) {
                    Ok(()) => removed += 1,
                    Err(e) => errors.push(format!("#{id}: {e}")),
                }
            }
            let (msg, level) = if errors.is_empty() {
                (
                    format!(
                        "Moved {} to library trash.",
                        theme::plural(removed, "book", "books")
                    ),
                    theme::StatusLevel::Success,
                )
            } else {
                (
                    format!(
                        "Moved {} to library trash ({}).",
                        theme::plural(removed, "book", "books"),
                        theme::plural(errors.len(), "error", "errors")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(Library::open(&root)?, msg, level))
        });
    }

    pub(crate) fn bulk_save_to_disk(&mut self, tx: &mut Tx) {
        let Some(lib) = &self.library else { return };
        let root = lib.root.clone();
        let books: Vec<Book> = lib
            .books
            .iter()
            .filter(|b| self.selected_books.contains(&b.id))
            .cloned()
            .collect();
        if books.is_empty() {
            return;
        }
        tx.open_folder(
            dialog("Choose a folder for the selected books"),
            move |s: &mut State, answer, _| {
                if let Some(out) = s.picked(answer) {
                    s.run("Saving selected books…", move || {
                        let options = bindery_catalogue::export::Options::desktop();
                        let report = options.save_books(&root, &books, &out);
                        let mut message = format!(
                            "Saved {} to {}.",
                            theme::plural(report.saved, "book", "books"),
                            out.display()
                        );
                        let level = if report.errors.is_empty() {
                            theme::StatusLevel::Success
                        } else {
                            message.push('\n');
                            message.push_str(&report.errors.join("\n"));
                            theme::StatusLevel::Error
                        };
                        Ok(Update::Notice(message, level))
                    });
                }
            },
        );
    }

    pub(crate) fn bulk_convert_and_add(&mut self, ext: &'static str) {
        let Some(lib) = &self.library else { return };
        let root = lib.root.clone();
        let candidates: Vec<Book> = lib
            .books
            .iter()
            .filter(|b| self.selected_books.contains(&b.id))
            .filter(|b| !b.formats.iter().any(|f| f.name.eq_ignore_ascii_case(ext)))
            .cloned()
            .collect();
        self.bulk_convert_visible = false;
        if candidates.is_empty() {
            self.set_error(format!(
                "None of the selected books have a convertible source format lacking {}.",
                ext.to_uppercase()
            ));
            return;
        }
        self.run("Converting selected books…", move || {
            let order = bindery_catalogue::preferences::input_format_order();
            let jobs: Vec<(i64, PathBuf)> = candidates
                .iter()
                .filter_map(|b| {
                    let fmt = preferred_convertible_format(&b.formats, &order)?;
                    Some((b.id, b.file(&root, fmt).ok()?))
                })
                .collect();
            if jobs.is_empty() {
                return Err(format!(
                    "None of the selected books have a convertible source format lacking {}.",
                    ext.to_uppercase()
                ));
            }
            let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let mut converted = 0usize;
            let mut errors = Vec::new();
            for (id, src) in jobs {
                let out = temp.path().join(format!("book-{id}.{ext}"));
                match bindery_catalogue::conversion::convert(&root, id, &src, &out)
                    .and_then(|()| bindery_catalogue::attach_format(&root, id, &out, false))
                {
                    Ok(()) => converted += 1,
                    Err(e) => errors.push(format!("#{id}: {e}")),
                }
            }
            let (msg, level) = if errors.is_empty() {
                (
                    format!(
                        "Converted {} to {}.",
                        theme::plural(converted, "book", "books"),
                        ext.to_uppercase()
                    ),
                    theme::StatusLevel::Success,
                )
            } else {
                (
                    format!(
                        "Converted {} to {} ({}: {}).",
                        theme::plural(converted, "book", "books"),
                        ext.to_uppercase(),
                        theme::plural(errors.len(), "error", "errors"),
                        errors.join("; ")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(Library::open(&root)?, msg, level))
        });
    }

    fn attach_conversion(&mut self, ext: &'static str, replace: bool) {
        let (Some(root), Some(id), Some(source)) =
            (self.root(), self.selected, self.selected_path())
        else {
            return;
        };
        self.conversion_editor = None;
        self.conversion_visible = false;
        self.run("Converting for the library…", move || {
            let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let out = temp.path().join(format!("book.{ext}"));
            bindery_catalogue::conversion::convert(&root, id, &source, &out)
                .map_err(|e| e.to_string())?;
            bindery_catalogue::attach_format(&root, id, &out, replace)
                .map_err(|e| e.to_string())?;
            let verb = if replace { "Updated" } else { "Added" };
            Ok(Update::Catalogue(
                Library::open(&root)?,
                format!("{verb} {} for this book.", ext.to_uppercase()),
                theme::StatusLevel::Success,
            ))
        });
    }
    fn convert(&mut self, tx: &mut Tx) {
        let (Some(root), Some(id), Some(src)) = (self.root(), self.selected, self.selected_path())
        else {
            return;
        };
        let default_ext = if self.tools.prefs.output_format.is_empty() {
            "epub".to_owned()
        } else {
            self.tools.prefs.output_format.to_ascii_lowercase()
        };
        let options = FileDialogOptions {
            file_name: src
                .with_extension(&default_ext)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned()),
            ..dialog("Convert to file · choose the output format by filename extension")
        };
        tx.save_file(options, move |s: &mut State, answer, _| {
            if let Some(out) = s.picked(answer) {
                s.run("Converting book…", move || {
                    actions::convert(&root, id, &src, &out)?;
                    Ok(Update::Notice(
                        format!("Saved {}.", out.display()),
                        theme::StatusLevel::Success,
                    ))
                });
            }
        });
    }
    fn view_book(&mut self, tx: &mut Tx) {
        let (Some(root), Some(src)) = (self.root(), self.selected_path()) else {
            return;
        };
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "book".into());
        match actions::open_with_system(&root, &src, tx) {
            Ok(()) => self.set_success(format!("Opened {name} in default reader app.")),
            Err(e) => self.set_error(e),
        }
    }
}

pub(crate) fn dialog(title: &str) -> FileDialogOptions {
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
            s.cover_loader.set_waker(w.clone());
            s.grid_cover_loader.set_waker(w.clone());
            s.repair_cover_loader.set_waker(w.clone());
            s.trash_loader.set_waker(w.clone());
            s.prefs_loader.set_waker(w.clone());
            s.images = Some(rune::ImageCache::new(w));
            s.load_cover();
            s.refresh_grid_covers();
        }),
        poll: Some(|s: &mut State, now, tx| {
            let zoom_changed = s.cover_lightbox && s.cover_zoom.poll(now, tx);
            let wireless_changed = s.poll_devices();
            let job_changed = s.poll_job(tx);
            let bg_changed = s.poll_background_loads();
            s.sync_window(tx);
            zoom_changed || wireless_changed || job_changed || bg_changed
        }),
        ..AppSpec::new("Bindery · Library", (1180.0, 760.0), State::init, ui::view)
    };
    let mut app = rune::App::new(spec)
        .on_popup_menu(|s: &mut State, req, _| {
            s.popup_menu = Some(req);
        })
        .on_open_files(|s: &mut State, files, _| {
            s.open_external_files(files);
        })
        .on_close_request(|s: &mut State, _| {
            if let Some(ed) = s.editor.as_mut()
                && ed.is_dirty()
                && !ed.confirm_discard
            {
                ed.confirm_discard = true;
                return rune::CloseResponse::Defer;
            }
            rune::CloseResponse::Close
        });
    for item in native_menu_items() {
        app = app.menu_item(item);
    }
    app.run();
}

fn shortcut(spec: &str) -> Option<rune::Shortcut> {
    spec.parse::<rune::Shortcut>().ok()
}

enum NativeMenuEntry {
    Separator(&'static str),
    Action {
        menu: &'static str,
        id: &'static str,
        title: &'static str,
        accel: Option<&'static str>,
        action: fn(&mut State, &mut Tx),
    },
}

const fn menu_entry(
    menu: &'static str,
    id: &'static str,
    title: &'static str,
    accel: Option<&'static str>,
    action: fn(&mut State, &mut Tx),
) -> NativeMenuEntry {
    NativeMenuEntry::Action {
        menu,
        id,
        title,
        accel,
        action,
    }
}

const NATIVE_MENU_ENTRIES: &[NativeMenuEntry] = &[
    // File menu
    menu_entry(
        "File",
        "menu-open-library",
        "Open Library…",
        Some("mod+o"),
        |s, tx| {
            if !s.busy && s.can_leave_editor() {
                s.editor = None;
                s.focused_inputs.clear();
                State::open(tx, false);
            }
        },
    ),
    menu_entry(
        "File",
        "menu-create-library",
        "Create Library…",
        Some("mod+shift+n"),
        |s, tx| {
            if !s.busy && s.can_leave_editor() {
                s.editor = None;
                s.focused_inputs.clear();
                State::open(tx, true);
            }
        },
    ),
    NativeMenuEntry::Separator("File"),
    menu_entry(
        "File",
        "menu-add-books",
        "Add Books…",
        Some("mod+i"),
        |s, tx| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                tx.open_files(
                    dialog("Add books to the library"),
                    |s: &mut State, result, _| {
                        if let Some(files) = s.picked(result) {
                            s.import(files);
                        }
                    },
                );
            }
        },
    ),
    menu_entry(
        "File",
        "menu-add-folder",
        "Add Folder Recursively…",
        None,
        |s, tx| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                tx.open_folder(
                    dialog("Choose a folder of books to import recursively"),
                    |s: &mut State, result, _| {
                        if let Some(dir) = s.picked(result) {
                            s.import_folder_recursive(&dir);
                        }
                    },
                );
            }
        },
    ),
    menu_entry("File", "menu-add-empty", "Add Empty Book", None, |s, _| {
        if s.library.is_some() && !s.busy && s.can_leave_editor() {
            s.leave_transient_screens();
            s.tools_visible = false;
            s.close_devices();
            s.add_empty_book();
        }
    }),
    menu_entry(
        "File",
        "menu-import-purchased",
        "Import Purchased Books…",
        None,
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_protected();
            }
        },
    ),
    NativeMenuEntry::Separator("File"),
    menu_entry(
        "File",
        "menu-refresh",
        "Refresh Library",
        Some("mod+r"),
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.editor = None;
                s.focused_inputs.clear();
                s.refresh();
            }
        },
    ),
    // Book menu
    menu_entry("Book", "menu-view-book", "View Book", None, |s, tx| {
        if !s.busy && s.selected.is_some() {
            s.view_book(tx);
        }
    }),
    menu_entry(
        "Book",
        "menu-edit-metadata",
        "Edit Metadata…",
        None,
        |s, _| {
            if !s.busy && s.selected.is_some() && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.edit();
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-bulk-edit",
        "Bulk Edit Selected…",
        None,
        |s, _| {
            if !s.busy && !s.selected_books.is_empty() && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_bulk_editor();
            }
        },
    ),
    NativeMenuEntry::Separator("Book"),
    menu_entry(
        "Book",
        "menu-convert-add",
        "Convert & Add Formats…",
        None,
        |s, _| {
            if !s.busy && s.book().is_some_and(|b| !b.formats.is_empty()) && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.details_visible = true;
                s.conversion_visible = true;
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-embed-metadata",
        "Embed Metadata",
        None,
        |s, _| {
            if !s.busy
                && let Some(id) = s.selected
                && s.can_leave_editor()
            {
                s.editor = None;
                s.focused_inputs.clear();
                s.embed_metadata_for(vec![id]);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-save-disk",
        "Save to Disk…",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
                s.save_to_disk(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-reveal-folder",
        "Reveal Book Folder",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
                s.open_book_folder(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-copy-metadata",
        "Copy Book Metadata",
        None,
        |s, tx| {
            if !s.busy && s.selected.is_some() {
                s.copy_book_metadata(tx);
            }
        },
    ),
    menu_entry(
        "Book",
        "menu-annotations",
        "Annotations…",
        None,
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                let book_id = s.selected;
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.open_annotations(book_id);
            }
        },
    ),
    NativeMenuEntry::Separator("Book"),
    menu_entry(
        "Book",
        "menu-remove-book",
        "Remove from Library…",
        None,
        |s, _| {
            if !s.busy && s.selected.is_some() && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.details_visible = true;
                s.confirming_removal = true;
            }
        },
    ),
    // View menu
    menu_entry(
        "View",
        "menu-toggle-tag-browser",
        "Toggle Tag Browser",
        Some("mod+shift+t"),
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.tag_browser_open = !s.tag_browser_open;
            }
        },
    ),
    menu_entry(
        "View",
        "menu-toggle-cover-grid",
        "Toggle Cover Grid",
        Some("mod+shift+g"),
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.cover_grid = !s.cover_grid;
                s.refresh_grid_covers();
            }
        },
    ),
    menu_entry(
        "View",
        "menu-toggle-details",
        "Toggle Book Details",
        Some("mod+shift+d"),
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.tools_visible = false;
                s.close_devices();
                s.details_visible = !s.details_visible;
            }
        },
    ),
    NativeMenuEntry::Separator("View"),
    menu_entry(
        "View",
        "menu-find-book-text",
        "Find in Book Text…",
        Some("mod+shift+f"),
        |s, _| {
            if s.library.is_some() && !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.full_text = Some(Default::default());
                s.clear_message();
            }
        },
    ),
    menu_entry(
        "View",
        "menu-cycle-theme",
        "Cycle Theme (Auto / Light / Dark)",
        None,
        |s, tx| {
            if !s.busy {
                s.cycle_theme(tx);
            }
        },
    ),
    // Tools menu
    menu_entry(
        "Tools",
        "menu-library-tools",
        "Library Tools",
        None,
        |s, _| {
            if !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_tools();
            }
        },
    ),
    menu_entry("Tools", "menu-devices", "Devices", None, |s, _| {
        if !s.busy && s.can_leave_editor() {
            s.leave_transient_screens();
            s.tools_visible = false;
            s.show_devices();
        }
    }),
    NativeMenuEntry::Separator("Tools"),
    menu_entry(
        "Tools",
        "menu-preferences",
        "Preferences…",
        Some("mod+comma"),
        |s, _| {
            if !s.busy && s.can_leave_editor() {
                s.leave_transient_screens();
                s.open_tools();
                s.tools.select_preferences_tab();
            }
        },
    ),
    // Help menu
    menu_entry(
        "Help",
        "menu-shortcuts",
        "Keyboard Shortcuts",
        Some("mod+slash"),
        |s, _| {
            s.shortcuts_open = !s.shortcuts_open;
        },
    ),
];

pub(crate) fn native_menu_items() -> Vec<rune::MenuItem<State>> {
    NATIVE_MENU_ENTRIES
        .iter()
        .map(|entry| match *entry {
            NativeMenuEntry::Separator(menu) => rune::MenuItem::separator().menu(menu),
            NativeMenuEntry::Action {
                menu,
                id,
                title,
                accel,
                action,
            } => {
                let mut item = rune::MenuItem::new(title, action).id(id).menu(menu);
                if let Some(sc) = accel.and_then(shortcut) {
                    item = item.key_equivalent(sc).keys_first();
                }
                item
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn trigger_native_menu(state: &mut State, id: &str, tx: &mut Tx) -> bool {
    for entry in NATIVE_MENU_ENTRIES {
        if let NativeMenuEntry::Action {
            id: entry_id,
            action,
            ..
        } = *entry
            && entry_id == id
        {
            action(state, tx);
            return true;
        }
    }
    false
}

pub(crate) fn preferred_convertible_format<'a>(
    formats: &'a [bindery_catalogue::library::Format],
    order: &[String],
) -> Option<&'a bindery_catalogue::library::Format> {
    formats
        .iter()
        .filter(|f| {
            bindery_formats::INPUT_FORMATS
                .iter()
                .any(|i| i.eq_ignore_ascii_case(&f.name))
        })
        .min_by_key(|f| {
            (
                order
                    .iter()
                    .position(|p| p.eq_ignore_ascii_case(&f.name))
                    .unwrap_or(usize::MAX),
                f.name.to_ascii_lowercase(),
            )
        })
}
