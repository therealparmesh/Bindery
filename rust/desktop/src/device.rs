pub(crate) mod convert;
pub(crate) mod kobo;
pub(crate) mod mtp;
pub(crate) mod xteink;
use crate::{
    State, Update, dialog,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, danger_button, filled_button, heading, headline, muted,
        text_field, tonal_button,
    },
};
use bindery_devices::{
    DeviceBook, Driver, TransferBook, folder,
    wireless::{Event, LibraryIdentity, Options, Wireless},
};
use rune::{El, FileDialogOptions, ScrollSpec, TextEdit, Tx, col, row};
use rune_kit::{Collapsible, Field, NumberField, NumberFieldState, ScrollBar};
use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct Mounted {
    pub(crate) name: String,
    pub(crate) profile: Box<folder::Profile>,
    pub(crate) storage: folder::Storage,
}
const DRIVER_LAYOUT_PRESETS: [&str; 2] =
    ["{author_sort}/{title} - {authors}", "{title} - {authors}"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum DriverLayout {
    AuthorTitle,
    TitleAuthor,
    Custom,
}

impl DriverLayout {
    fn from_prefs(prefs: &folder::DriverPreferences) -> (Self, String) {
        let trimmed = prefs.save_template.trim();
        let flat = !prefs.supports_subdirs || !prefs.use_subdirs;
        if flat {
            let leaf = trimmed.rsplit('/').next().unwrap_or(trimmed).trim();
            if leaf == DRIVER_LAYOUT_PRESETS[1] {
                return (Self::TitleAuthor, leaf.to_owned());
            }
            return (Self::Custom, leaf.to_owned());
        }
        let layout = if trimmed == DRIVER_LAYOUT_PRESETS[0] {
            Self::AuthorTitle
        } else if trimmed == DRIVER_LAYOUT_PRESETS[1] {
            Self::TitleAuthor
        } else {
            Self::Custom
        };
        (layout, prefs.save_template.clone())
    }

    fn index(self, supports_subdirs: bool) -> usize {
        if supports_subdirs {
            match self {
                Self::AuthorTitle => 0,
                Self::TitleAuthor => 1,
                Self::Custom => 2,
            }
        } else {
            match self {
                Self::TitleAuthor => 0,
                Self::AuthorTitle | Self::Custom => 1,
            }
        }
    }

    fn from_index(idx: usize, supports_subdirs: bool) -> Self {
        if supports_subdirs {
            match idx {
                0 => Self::AuthorTitle,
                1 => Self::TitleAuthor,
                _ => Self::Custom,
            }
        } else {
            match idx {
                0 => Self::TitleAuthor,
                _ => Self::Custom,
            }
        }
    }
}

#[derive(Clone, Copy)]
struct KoboTransferOptions {
    legacy: bool,
    kepubify: Option<bool>,
    upload_covers: bool,
}

struct DriverEditor {
    prefs: folder::DriverPreferences,
    available_formats: Vec<String>,
    selected_formats: std::collections::BTreeSet<String>,
    layout: DriverLayout,
    layout_dirty: bool,
    template: TextEdit,
    kobo: Option<KoboTransferOptions>,
}

impl DriverEditor {
    fn open(profile: &folder::Profile) -> std::io::Result<Self> {
        let prefs = profile.driver_preferences()?;
        let mut available_formats = Vec::new();
        for ext in profile.formats.iter().chain(prefs.format_map.iter()) {
            let lower = ext.trim().to_ascii_lowercase();
            if !lower.is_empty() && !available_formats.contains(&lower) {
                available_formats.push(lower);
            }
        }
        let selected_formats: std::collections::BTreeSet<String> = prefs
            .format_map
            .iter()
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect();
        let (layout, tpl) = DriverLayout::from_prefs(&prefs);
        let template = TextEdit::new(&tpl);
        let kobo = if profile.kobo() {
            let legacy = profile.config == "KOBO";
            let cover = bindery_devices::kobo_covers::Preferences::load(legacy)?;
            let kepubify = (!legacy)
                .then(bindery_devices::kobo_send::Settings::load)
                .transpose()?
                .map(|s| s.kepubify);
            Some(KoboTransferOptions {
                legacy,
                kepubify,
                upload_covers: cover.upload_covers,
            })
        } else {
            None
        };
        Ok(Self {
            prefs,
            available_formats,
            selected_formats,
            layout,
            layout_dirty: false,
            template,
            kobo,
        })
    }

    fn resolved_template(&self) -> String {
        match self.layout {
            DriverLayout::AuthorTitle => DRIVER_LAYOUT_PRESETS[0].to_owned(),
            DriverLayout::TitleAuthor => DRIVER_LAYOUT_PRESETS[1].to_owned(),
            DriverLayout::Custom => self.template.text.trim().to_owned(),
        }
    }

    fn prepared(&self) -> (folder::DriverPreferences, Option<KoboTransferOptions>) {
        let mut next = self.prefs.clone();
        // Preserve existing priority order for retained formats, then append newly enabled formats.
        let mut ordered = Vec::new();
        for ext in &self.prefs.format_map {
            let lower = ext.trim().to_ascii_lowercase();
            if self.selected_formats.contains(&lower) && !ordered.contains(&lower) {
                ordered.push(lower);
            }
        }
        for ext in &self.available_formats {
            if self.selected_formats.contains(ext) && !ordered.contains(ext) {
                ordered.push(ext.clone());
            }
        }
        next.format_map = ordered;
        if self.layout_dirty {
            next.save_template = self.resolved_template();
            if next.supports_subdirs {
                next.use_subdirs = next.save_template.contains('/');
            }
        }
        (next, self.kobo)
    }
}

pub(crate) struct Devices {
    pub(crate) model: Option<Mounted>,
    pub(crate) visible: bool,
    conversion: Option<convert::Prompt>,
    generation: u64,
    pub(crate) auto_convert: bool,
    drivers: Vec<Driver>,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) mounted_selected: Option<usize>,
    confirm_mounted: Option<std::path::PathBuf>,
    driver_editor: Option<DriverEditor>,
    pub(crate) storage_edit: Option<TextEdit>,
    kobo_shelf: TextEdit,
    pub(crate) books: Vec<DeviceBook>,
    pub(crate) mounted_filter: TextEdit,
    pub(crate) waker: Option<Arc<dyn Fn() + Send + Sync>>,
    wireless: Option<Wireless>,
    pub(crate) wireless_copy: rune_kit::CopyButtonState,
    stopping: Option<std::thread::JoinHandle<()>>,
    wireless_autostart: bool,
    startup_library: Option<PathBuf>,
    pub(crate) reader: Option<String>,
    pub(crate) wireless_rename: Option<TextEdit>,
    accepted: Vec<String>,
    remote: Vec<DeviceBook>,
    pub(crate) wireless_filter: TextEdit,
    selected: Option<usize>,
    confirm_delete: bool,
    password: TextEdit,
    port: NumberFieldState,
    bind: TextEdit,
    pub(crate) sync_marks: std::collections::BTreeSet<i64>,
    status: String,
    mtp: mtp::Panel,
    xteink: xteink::Panel,
    android_usb_app: bindery_devices::presets::ReadingApp,
    android_mtp_app: bindery_devices::presets::ReadingApp,
    network_settings_open: bool,
    advanced_open: bool,
    inventory_visible: bool,
    loaded: bool,
}

impl Default for Devices {
    fn default() -> Self {
        Self {
            visible: false,
            conversion: None,
            generation: 0,
            auto_convert: false,
            model: None,
            drivers: vec![],
            folder: None,
            mounted_selected: None,
            confirm_mounted: None,
            driver_editor: None,
            storage_edit: None,
            kobo_shelf: TextEdit::new(""),
            books: vec![],
            mounted_filter: TextEdit::new(""),
            waker: None,
            wireless: None,
            wireless_copy: rune_kit::CopyButtonState::new(),
            stopping: None,
            wireless_autostart: false,
            startup_library: None,
            reader: None,
            wireless_rename: None,
            accepted: vec![],
            remote: vec![],
            wireless_filter: TextEdit::new(""),
            selected: None,
            confirm_delete: false,
            password: TextEdit::new("").secure(),
            port: NumberFieldState::new(Some(0.0)),
            bind: TextEdit::new("0.0.0.0"),
            sync_marks: Default::default(),
            status: String::new(),
            mtp: Default::default(),
            xteink: Default::default(),
            android_usb_app: bindery_devices::presets::ReadingApp::GenericEpub,
            android_mtp_app: bindery_devices::presets::ReadingApp::GenericEpub,
            network_settings_open: false,
            advanced_open: false,
            inventory_visible: false,
            loaded: false,
        }
    }
}
impl Devices {
    pub(crate) fn disconnect(&mut self) {
        if let Some(w) = self.wireless.take() {
            let previous = self.stopping.take();
            self.stopping = std::thread::Builder::new()
                .name("wireless-stop".into())
                .spawn(move || {
                    if let Some(prev) = previous {
                        let _ = prev.join();
                    }
                    drop(w);
                })
                .ok();
        }
        self.conversion = None;
        self.generation = self.generation.wrapping_add(1);
        self.sync_marks.clear();
        self.accepted.clear();
        self.reader = None;
        self.wireless_rename = None;
        self.remote.clear();
        self.wireless_filter = TextEdit::new("");
        self.selected = None;
        self.confirm_delete = false;
        self.status.clear();
    }
    pub(crate) fn clear_conversion(&mut self) {
        self.conversion = None;
    }
    pub(crate) fn close_driver_editor(&mut self) {
        self.driver_editor = None;
    }
    pub(crate) fn apply_wireless_renamed(&mut self, name: String) -> bool {
        if self.wireless.is_some() && self.reader.is_some() {
            self.reader = Some(name);
            self.wireless_rename = None;
            true
        } else {
            false
        }
    }
    pub(crate) fn invalidate_settings_if_idle(&mut self) {
        if self.wireless.is_none() {
            self.loaded = false;
        }
    }
    #[cfg(test)]
    pub(crate) fn has_conversion(&self) -> bool {
        self.conversion.is_some()
    }
    #[cfg(test)]
    pub(crate) fn set_wireless_autostart(&mut self, enabled: bool) {
        self.wireless_autostart = enabled;
    }
    #[cfg(test)]
    pub(crate) fn arm_xteink_test_confirm(&mut self, expanded: bool) {
        self.xteink.arm_test_confirm(expanded);
    }
    #[cfg(test)]
    pub(crate) fn has_xteink_confirm(&self) -> bool {
        self.xteink.has_confirm()
    }
    #[cfg(test)]
    pub(crate) fn settings_loaded(&self) -> bool {
        self.loaded
    }
    #[cfg(test)]
    pub(crate) fn set_test_wireless_reader(&mut self, name: &str) {
        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity {
                    name: "Test".into(),
                    uuid: "test-uuid".into(),
                    root: None,
                    custom_fields: Default::default(),
                },
            },
            Arc::new(|| {}),
        )
        .expect("loopback wireless listener");
        self.wireless = Some(service);
        self.reader = Some(name.to_owned());
    }
    #[cfg(test)]
    pub(crate) fn set_test_wireless_books(&mut self, books: Vec<DeviceBook>) {
        self.remote = books;
    }
    #[cfg(test)]
    pub(crate) fn arm_test_wireless_delete(&mut self, index: usize) {
        self.selected = Some(index);
        self.confirm_delete = true;
    }
    #[cfg(test)]
    pub(crate) fn arm_test_mounted_remove(&mut self, index: usize, path: PathBuf) {
        self.mounted_selected = Some(index);
        self.confirm_mounted = Some(path);
    }
    pub(crate) fn set_mounted_folder(
        &mut self,
        dir: PathBuf,
        books: Vec<DeviceBook>,
        model: Option<Mounted>,
    ) {
        if self.folder.as_ref() != Some(&dir) {
            self.mounted_filter = TextEdit::new("");
            self.kobo_shelf = TextEdit::new("");
        }
        self.clear_mounted_editors();
        self.model = model;
        self.folder = Some(dir);
        self.books = books;
    }

    pub(crate) fn set_reading_app(
        &mut self,
        transport: bindery_devices::presets::Transport,
        app: bindery_devices::presets::ReadingApp,
    ) {
        match transport {
            bindery_devices::presets::Transport::Android => self.android_usb_app = app,
            bindery_devices::presets::Transport::Mtp => self.android_mtp_app = app,
        }
    }

    pub(crate) fn refresh_reading_apps(&mut self) {
        self.android_usb_app =
            bindery_devices::presets::current(bindery_devices::presets::Transport::Android);
        self.android_mtp_app =
            bindery_devices::presets::current(bindery_devices::presets::Transport::Mtp);
    }

    fn clear_mounted_editors(&mut self) {
        self.mounted_selected = None;
        self.driver_editor = None;
        self.storage_edit = None;
        self.confirm_mounted = None;
    }
    pub(crate) fn dismiss_inline_state(&mut self) -> bool {
        let mut dismissed = false;
        if self.confirm_delete {
            self.confirm_delete = false;
            let w_needle = self.wireless_filter.text.trim().to_lowercase();
            let visible = self.wireless.is_some()
                && self.reader.is_some()
                && self
                    .selected
                    .and_then(|i| self.remote.get(i))
                    .is_some_and(|b| device_book_matches_filter(b, &w_needle, false));
            if visible {
                dismissed = true;
            }
        }
        if let Some(confirm_path) = self.confirm_mounted.take() {
            let m_needle = self.mounted_filter.text.trim().to_lowercase();
            let visible = self.folder.as_ref().is_some_and(|folder| {
                self.mounted_selected
                    .and_then(|i| self.books.get(i))
                    .filter(|b| device_book_matches_filter(b, &m_needle, true))
                    .filter(|b| {
                        b.kobo
                            .as_ref()
                            .is_none_or(|k| k.sideloaded && k.available_file)
                    })
                    .is_some_and(|b| folder.join(&b.path) == confirm_path)
            });
            if visible {
                dismissed = true;
            }
        }
        if self.mtp.dismiss_inline_state() {
            dismissed = true;
        }
        if self.xteink.dismiss_inline_state() {
            dismissed = true;
        }
        if self.driver_editor.take().is_some() {
            dismissed = true;
        }
        if self.storage_edit.take().is_some() {
            dismissed = true;
        }
        if self.wireless_rename.take().is_some() {
            dismissed = true;
        }
        dismissed
    }
    pub(crate) fn disconnect_folder(&mut self) {
        self.folder = None;
        self.model = None;
        self.books.clear();
        self.mounted_filter = TextEdit::new("");
        self.kobo_shelf = TextEdit::new("");
        self.clear_mounted_editors();
    }
    pub(crate) fn is_connected(&self) -> bool {
        self.reader.is_some()
            || self.folder.is_some()
            || self.mtp.is_connected()
            || self.xteink.is_connected()
    }
    pub(crate) fn connected_label(&self) -> Option<String> {
        if let Some(r) = &self.reader {
            return Some(r.clone());
        }
        if let Some(m) = &self.model {
            return Some(m.name.clone());
        }
        if let Some(p) = &self.folder {
            return Some(
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string()),
            );
        }
        if let Some(label) = self.mtp.connected_label() {
            return Some(label);
        }
        self.xteink.connected_label()
    }
    fn book_on_wireless(&self, book: &crate::Book) -> bool {
        self.reader.is_some()
            && self.remote.iter().any(|db| {
                matches_library_book(
                    book,
                    db.uuid.as_deref(),
                    db.application_id,
                    &db.title,
                    &db.authors,
                )
            })
    }
    pub(crate) fn book_on_device(&self, book: &crate::Book) -> bool {
        self.book_on_wireless(book)
            || (self.folder.is_some()
                && self.books.iter().any(|db| {
                    matches_library_book(
                        book,
                        db.uuid.as_deref(),
                        db.application_id,
                        &db.title,
                        &db.authors,
                    )
                }))
            || self.mtp.books().iter().any(|cb| {
                matches_library_book(
                    book,
                    cb.uuid.as_deref(),
                    cb.application_id,
                    &cb.title,
                    &cb.authors,
                )
            })
            || self.xteink.books().iter().any(|xb| {
                matches_library_book(book, xb.uuid.as_deref(), None, &xb.title, &xb.authors)
            })
    }
}

fn normalize_match_text(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn matches_library_book(
    book: &crate::Book,
    uuid: Option<&str>,
    application_id: Option<i64>,
    title: &str,
    authors: &[String],
) -> bool {
    if let Some(dev_uuid) = uuid.filter(|s| !s.is_empty())
        && let Some(lib_uuid) = book
            .extra
            .get("uuid")
            .and_then(|v| v.first())
            .filter(|s| !s.is_empty())
    {
        return dev_uuid.eq_ignore_ascii_case(lib_uuid);
    }
    if application_id == Some(book.id) {
        return true;
    }
    let lib_title = normalize_match_text(&book.title);
    let dev_title = normalize_match_text(title);
    if lib_title.is_empty() || lib_title != dev_title {
        return false;
    }
    if book.authors.is_empty() || authors.is_empty() {
        return true;
    }
    let mut lib_candidates: Vec<String> = Vec::new();
    let lib_joined = normalize_match_text(&book.authors.join(" & "));
    if !lib_joined.is_empty() {
        lib_candidates.push(lib_joined);
    }
    for a in &book.authors {
        let norm = normalize_match_text(a);
        if !norm.is_empty() {
            lib_candidates.push(norm);
        }
    }
    if let Some(sort) = book.extra.get("author_sort").and_then(|v| v.first()) {
        let norm = normalize_match_text(sort);
        if !norm.is_empty() {
            lib_candidates.push(norm);
        }
    }
    let dev_joined = normalize_match_text(&authors.join(" & "));
    if !dev_joined.is_empty() && lib_candidates.contains(&dev_joined) {
        return true;
    }
    authors.iter().any(|a| {
        let norm = normalize_match_text(a);
        !norm.is_empty() && lib_candidates.contains(&norm)
    })
}
fn safe_remote_filename(path: &str) -> String {
    let seg = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let stripped =
        if seg.as_bytes().get(1) == Some(&b':') && seg.as_bytes()[0].is_ascii_alphabetic() {
            &seg[2..]
        } else {
            seg
        };
    Path::new(stripped)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("book.epub")
        .to_owned()
}

fn mounted_books_for(dir: &Path, model: Option<&Mounted>) -> std::io::Result<Vec<DeviceBook>> {
    match model {
        Some(m) => folder::mounted_books(dir, &m.profile, m.storage),
        None => folder::folder_books(dir),
    }
}

fn mounted_send_formats(model: Option<&Mounted>) -> std::io::Result<Vec<String>> {
    match model {
        Some(m) => m.profile.send_formats(),
        None => folder::Profile::folder().send_formats(),
    }
}

struct StorageRenameSpec<'a> {
    row_key: &'static str,
    input_key: &'static str,
    cancel_key: &'static str,
    save_key: &'static str,
    label: &'static str,
    placeholder: &'static str,
    edit: &'a TextEdit,
    busy: bool,
    p: Palette,
}

fn storage_rename_row(
    spec: StorageRenameSpec<'_>,
    accessor: impl Fn(&mut State) -> &mut TextEdit + 'static,
    on_cancel: impl Fn(&mut State, &mut Tx) + 'static,
    on_save: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let kit = crate::theme::kit_ref(spec.p);
    row()
        .key(spec.row_key)
        .w_full()
        .flex_wrap()
        .gap(8.)
        .items_end()
        .child(
            Field::new()
                .label(spec.label)
                .control(text_field(
                    spec.edit,
                    spec.input_key,
                    spec.label,
                    spec.placeholder,
                    spec.p,
                    !spec.busy,
                    accessor,
                ))
                .build(kit)
                .grow(1.)
                .min_w(160.),
        )
        .child(
            row()
                .gap(8.)
                .child(button(
                    spec.cancel_key,
                    "Cancel",
                    spec.p,
                    !spec.busy,
                    on_cancel,
                ))
                .child(filled_button(
                    spec.save_key,
                    "Save name",
                    spec.p,
                    !spec.busy && !spec.edit.text.trim().is_empty(),
                    on_save,
                )),
        )
}

struct DeviceBookFilterSpec<'a> {
    filter: &'a TextEdit,
    total: usize,
    shown: usize,
    input_key: &'static str,
    input_label: &'static str,
    empty_key: &'static str,
    empty_msg: &'static str,
    no_matches_key: &'static str,
    no_matches_msg: &'static str,
    clear_key: &'static str,
    busy: bool,
    p: Palette,
}

fn device_book_filter_and_empty(
    spec: DeviceBookFilterSpec<'_>,
    accessor: fn(&mut State) -> &mut TextEdit,
) -> (Option<El>, Option<El>) {
    let kit = crate::theme::kit_ref(spec.p);
    let filter_el = (spec.total > 5 || !spec.filter.text.is_empty()).then(|| {
        crate::theme::search_input_control(
            spec.filter,
            spec.input_label,
            "Filter books on reader…",
            spec.p,
            !spec.busy,
            accessor,
            move |s: &mut State, _| accessor(s).replace_text(""),
        )
        .build(kit)
        .key(spec.input_key)
    });
    let empty_el = if spec.total == 0 {
        Some(muted(spec.empty_msg, spec.p).key(spec.empty_key))
    } else if spec.shown == 0 {
        Some(
            row()
                .key(spec.no_matches_key)
                .w_full()
                .gap(8.)
                .center_y()
                .flex_wrap()
                .child(muted(spec.no_matches_msg, spec.p).grow(1.).min_w(0.))
                .child(button(
                    spec.clear_key,
                    "Clear filter",
                    spec.p,
                    !spec.busy,
                    move |s, _| accessor(s).replace_text(""),
                )),
        )
    } else {
        None
    };
    (filter_el, empty_el)
}

fn device_book_matches_filter(book: &DeviceBook, needle: &str, include_path: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    book.title.to_lowercase().contains(needle)
        || (include_path && book.path.to_lowercase().contains(needle))
        || book
            .authors
            .iter()
            .any(|a| a.to_lowercase().contains(needle))
}

struct ReceiveBookSpec {
    file_name: String,
    dialog_title: &'static str,
    import_label: &'static str,
    save_label: &'static str,
    import_success: String,
}

fn resolve_mounted_source(folder: &Path, rel: &str) -> Result<PathBuf, String> {
    let root = folder
        .canonicalize()
        .map_err(|_| "Reader storage disconnected.".to_owned())?;
    let source = root
        .join(rel)
        .canonicalize()
        .map_err(|_| "Reader book is unavailable.".to_owned())?;
    if !source.starts_with(&root) || !source.is_file() {
        return Err("Invalid reader book path.".into());
    }
    Ok(source)
}

fn import_staged_device_book(
    root: &Path,
    staged: &Path,
    success_msg: String,
) -> Result<Update, String> {
    let (_, warning) = bindery_catalogue::import_file(root, staged).map_err(|e| e.to_string())?;
    let (msg, level) = match warning {
        Some(w) => (w, crate::theme::StatusLevel::Info),
        None => (success_msg, crate::theme::StatusLevel::Success),
    };
    Ok(Update::Catalogue(crate::Library::open(root)?, msg, level))
}

fn send_books<T>(
    items: &[(i64, String)],
    destination: &str,
    mut send: impl FnMut(i64) -> std::io::Result<T>,
) -> (String, crate::theme::StatusLevel) {
    use crate::theme::{StatusLevel, plural};
    let errors: Vec<_> = items
        .iter()
        .filter_map(|(id, title)| {
            send(*id)
                .err()
                .map(|e| format!("{}: {e}", crate::book_error_label(*id, title)))
        })
        .collect();
    let count = plural(items.len() - errors.len(), "book", "books");
    if errors.is_empty() {
        (
            format!("Sent {count} to {destination}."),
            StatusLevel::Success,
        )
    } else {
        (
            format!("Sent {count} to {destination}. {}", errors.join("; ")),
            StatusLevel::Error,
        )
    }
}

impl State {
    fn book_send_targets(&self, ids: &[i64]) -> Vec<(i64, String)> {
        ids.iter()
            .map(|&id| {
                let title = self
                    .library
                    .as_ref()
                    .and_then(|lib| lib.books.iter().find(|b| b.id == id))
                    .map(|b| b.title.clone())
                    .unwrap_or_default();
                (id, title)
            })
            .collect()
    }
    pub(crate) fn send_current_to_connected(&mut self) {
        if self.devices.reader.is_some() {
            self.send_wireless(false);
        } else if self.devices.folder.is_some() {
            if let Some(id) = self.selected {
                self.send_folder_books(&[id], true);
            }
        } else if self.devices.mtp.is_connected() {
            self.send_mtp_default();
        } else if self.devices.xteink.is_connected() {
            self.xteink_send();
        }
    }
    pub(crate) fn show_devices(&mut self) {
        self.devices.visible = true;
        self.focused_inputs.clear();
        self.clear_message();
        self.load_device_settings();
    }
    fn load_device_settings(&mut self) {
        if self.devices.loaded {
            return;
        }
        self.devices.drivers = bindery_devices::drivers();
        self.devices.wireless_autostart = false;
        self.devices.password = TextEdit::new("").secure();
        self.devices.bind = TextEdit::new("0.0.0.0");
        let mut fixed_port: u16 = 0;
        if let Ok(v) = folder::config_file(bindery_devices::wireless::preferences::FILE) {
            let prefs = &v["extra_customization"];
            // A missing or null profile enables startup. Invalid credentials must
            // never turn a configured listener into a passwordless one.
            self.devices.wireless_autostart = match v.get("extra_customization") {
                None | Some(serde_json::Value::Null) => v.is_null() || v.is_object(),
                Some(serde_json::Value::Array(opts)) => {
                    opts.first().is_none_or(|v| v.as_bool() == Some(true))
                        && opts.get(2).is_none_or(|v| {
                            matches!(v, serde_json::Value::Null | serde_json::Value::String(_))
                        })
                        && opts.get(11).is_none_or(|v| {
                            matches!(v, serde_json::Value::Null | serde_json::Value::String(_))
                        })
                }
                _ => false,
            };
            if let Some(p) = prefs.get(2).and_then(|v| v.as_str()) {
                self.devices.password = TextEdit::new(p).secure();
            }
            if prefs.get(4).and_then(|v| v.as_bool()) == Some(true) {
                fixed_port = prefs
                    .get(5)
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.trim().parse::<u16>().ok())
                            .or_else(|| v.as_u64().and_then(|n| u16::try_from(n).ok()))
                    })
                    .unwrap_or(0);
            }
            if let Some(p) = prefs
                .get(11)
                .and_then(|v| v.as_str())
                .filter(|p| !p.is_empty())
            {
                self.devices.bind = TextEdit::new(p);
            }
        }
        self.devices.port = NumberFieldState::new(Some(f64::from(fixed_port)));
        self.devices.auto_convert = bindery_devices::conversion::auto_confirm().unwrap_or(false);
        self.devices.refresh_reading_apps();
        self.devices.loaded = true;
    }
    pub(crate) fn init_device_connections(&mut self) {
        self.load_device_settings();
        self.init_xteink();
        self.library_device_connections();
    }
    pub(crate) fn library_device_connections(&mut self) {
        if self.busy || self.devices.waker.is_none() || !self.devices.wireless_autostart {
            return;
        }
        let Some(root) = self.root() else { return };
        if self.devices.startup_library.as_ref() == Some(&root) {
            return;
        }
        self.devices.startup_library = Some(root);
        if self.devices.wireless.is_none()
            && let Err(e) = self.start_wireless(true)
        {
            self.devices.status = e;
        }
    }
    fn toggle_wireless_startup(&mut self) {
        let desired = !self.devices.wireless_autostart;
        let settings = if desired && self.devices.wireless.is_none() {
            match self.wireless_settings() {
                Ok(settings) => Some(settings),
                Err(e) => return self.set_error(e),
            }
        } else {
            None
        };
        self.run("Saving wireless startup setting…", move || {
            use bindery_devices::wireless::preferences;
            if let Some((bind, port, password)) = settings {
                preferences::save_connection(&password, &port.to_string(), &bind.to_string(), true)
            } else {
                preferences::set_autostart(desired)
            }
            .map_err(|e| e.to_string())?;
            Ok(Update::WirelessAutostart(desired))
        });
    }
    pub(crate) fn on_wireless_started(&mut self, service: Wireless) {
        self.devices.status.clear();
        self.devices.wireless = Some(service);
        if self.message == "Starting wireless connection…" {
            self.clear_message();
        }
    }
    pub(crate) fn apply_wireless_autostart(&mut self, desired: bool) {
        self.devices.wireless_autostart = desired;
        self.devices.startup_library = None;
        self.clear_message();
        self.library_device_connections();
        if !self.busy {
            self.set_success(if desired {
                "Wireless connection will start automatically."
            } else {
                "Wireless connection will start only when requested."
            });
        }
    }
    pub(crate) fn poll_devices(&mut self) -> bool {
        let xteink_changed = self.poll_xteink();
        let Some(w) = &self.devices.wireless else {
            return xteink_changed;
        };
        let events: Vec<_> = w.events.try_iter().collect();
        let changed = xteink_changed || !events.is_empty();
        for e in events {
            self.handle_wireless_event(e);
        }
        changed
    }

    fn handle_wireless_event(&mut self, e: Event) {
        self.devices.confirm_delete = false;
        match e {
            Event::Connected {
                name,
                formats,
                books,
            } => {
                self.devices.generation = self.devices.generation.wrapping_add(1);
                self.devices.sync_marks.clear();
                self.devices.reader = Some(name);
                self.devices.wireless_rename = None;
                self.devices.accepted = formats;
                self.devices.selected = None;
                self.devices.remote = books;
                self.devices.wireless_filter = TextEdit::new("");
                self.devices.status.clear();
                self.sync_on_device_filter();
            }
            Event::Books(books) => {
                self.devices.selected = None;
                self.devices.remote = books;
                self.sync_on_device_filter();
            }
            Event::Synchronized {
                changed,
                marks,
                future,
                transfer_error,
            } => {
                if let Some(marks) = marks {
                    self.devices.sync_marks = marks.into_iter().collect();
                }
                if changed {
                    if self.busy || self.editor.is_some() {
                        self.pending_refresh = true;
                    } else {
                        self.refresh();
                    }
                }
                let mut warnings = Vec::new();
                if !future.is_empty() {
                    warnings.push(format!(
                        "These library files have dates in the future and could not be sent: {}",
                        future.join(", ")
                    ));
                }
                if let Some(err) = transfer_error {
                    warnings.push(format!("Wireless format update failed: {err}"));
                }
                self.devices.status = warnings.join("\n");
            }
            Event::Disconnected(reason) => {
                self.devices.sync_marks.clear();
                self.devices.accepted.clear();
                self.devices.reader = None;
                self.devices.wireless_rename = None;
                self.devices.remote.clear();
                self.devices.wireless_filter = TextEdit::new("");
                self.devices.selected = None;
                self.devices.status = reason;
                self.sync_on_device_filter();
            }
        }
    }
    fn wireless_settings(&self) -> Result<(Ipv4Addr, u16, String), String> {
        let bind = self.devices.bind.text.trim().parse::<Ipv4Addr>().map_err(
            |_| "Enter a valid IPv4 address (like 192.168.1.10) or 0.0.0.0 for all networks.",
        )?;
        let port = self
            .devices
            .port
            .text()
            .trim()
            .parse::<u16>()
            .map_err(|_| "Enter a port between 0 and 65535.")?;
        Ok((bind, port, self.devices.password.text.clone()))
    }
    fn start_wireless(&mut self, autostart: bool) -> Result<(), String> {
        let (bind, port, password) = self.wireless_settings()?;
        let root = self
            .root()
            .ok_or("Open a library before connecting a wireless reader.")?;
        let waker = self
            .devices
            .waker
            .clone()
            .unwrap_or_else(|| Arc::new(|| {}));
        let stopping = self.devices.stopping.take();
        let preserved_error = (autostart
            && !self.message.is_empty()
            && self.message_level == crate::theme::StatusLevel::Error)
            .then(|| self.message.clone());
        self.run("Starting wireless connection…", move || {
            // A library switch may reuse the same fixed port.
            if let Some(previous) = stopping {
                let _ = previous.join();
            }
            let library = LibraryIdentity {
                name: root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                uuid: folder::library_uuid(&root).map_err(|e| e.to_string())?,
                root: Some(root.clone()),
                custom_fields: bindery_catalogue::custom::device_fields(&root, None)
                    .map_err(|e| e.to_string())?,
            };
            let service = Wireless::start(
                Options {
                    bind,
                    port,
                    password: password.clone(),
                    library,
                },
                waker,
            )
            .map_err(|e| e.to_string())?;
            if !autostart {
                bindery_devices::wireless::preferences::set_connection(
                    &password,
                    &port.to_string(),
                    &bind.to_string(),
                )
                .map_err(|e| format!("Could not save wireless settings: {e}"))?;
            }
            Ok(Update::WirelessStarted(Box::new(service)))
        });
        if let Some(err) = preserved_error {
            self.set_error(err);
        }
        Ok(())
    }
    fn open_mounted(model: Option<Mounted>, tx: &mut Tx) {
        tx.open_folder(
            dialog("Connected reader storage"),
            move |s: &mut State, answer, tx| {
                if s.busy {
                    return;
                }
                if let Some(dir) = s.picked(answer) {
                    s.choose_storage(dir, model, tx);
                }
            },
        );
    }
    fn choose_storage(&mut self, dir: PathBuf, model: Option<Mounted>, tx: &mut Tx) {
        if let Some(m) = model.as_ref().filter(|m| {
            m.profile.config == "PRS505"
                && m.storage != folder::Storage::Main
                && m.profile.main_storage.is_none()
        }) {
            let mut model = m.clone();
            tx.open_folder(
                dialog("Choose your Sony reader’s main storage folder"),
                move |s: &mut State, answer, _| {
                    if s.busy {
                        return;
                    }
                    if let Some(main) = s.picked(answer) {
                        model.profile.main_storage = Some(main);
                        s.read_mounted(dir, Some(model));
                    }
                },
            );
        } else {
            self.read_mounted(dir, model);
        }
    }
    fn read_mounted(&mut self, dir: PathBuf, model: Option<Mounted>) {
        let library = self.root();
        self.run("Reading reader storage…", move || {
            let mut model = model;
            let books = match &model {
                Some(m) => folder::open_mounted_for_library(
                    &dir,
                    &m.profile,
                    m.storage,
                    library.as_deref(),
                ),
                None => folder::folder_books(&dir),
            }
            .map_err(|e| e.to_string())?;
            if let Some(m) = &mut model
                && let Ok(Some(name)) = folder::storage_name(&dir, &m.profile)
            {
                m.name = name;
            }
            Ok(Update::Folder(
                dir,
                books,
                model,
                String::new(),
                crate::theme::StatusLevel::Info,
            ))
        });
    }
    fn rename_mounted(&mut self) {
        let (Some(dir), Some(mut model), Some(edit)) = (
            self.devices.folder.clone(),
            self.devices.model.clone(),
            &self.devices.storage_edit,
        ) else {
            return;
        };
        let trimmed = edit.text.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        let library = self.root();
        model.name = trimmed;
        self.run("Saving reader storage name…", move || {
            folder::rename_storage(
                &dir,
                &model.profile,
                model.storage,
                library.as_deref(),
                &model.name,
            )
            .map_err(|e| e.to_string())?;
            Ok(Update::StorageRenamed(dir, model.name))
        });
    }
    fn remove_mounted(&mut self) {
        let (Some(root), Some(i)) = (self.devices.folder.clone(), self.devices.mounted_selected)
        else {
            return;
        };
        let Some(book) = self.devices.books.get(i).cloned() else {
            return;
        };
        if self.devices.confirm_mounted.take() != Some(root.join(&book.path)) {
            return;
        }
        let model = self.devices.model.clone();
        self.run("Removing book from reader…", move || {
            let profile = model.as_ref().map(|m| m.profile.as_ref());
            let storage = model.as_ref().map_or(folder::Storage::Main, |m| m.storage);
            let books = folder::remove_mounted(&root, profile, storage, &book)
                .map_err(|e| e.to_string())?;
            Ok(Update::Folder(
                root,
                books,
                model,
                format!("Removed “{}”.", book.title),
                crate::theme::StatusLevel::Success,
            ))
        });
    }
    fn send_folder_books(&mut self, ids: &[i64], single_selected: bool) {
        let (Some(dir), Some(lib)) = (self.devices.folder.clone(), self.root()) else {
            return;
        };
        if ids.is_empty() {
            return;
        }
        let model = self.devices.model.clone();
        let formats_model = model.clone();
        let send_targets = self.book_send_targets(ids);
        let label = if single_selected {
            "Sending book to reader storage…"
        } else {
            "Sending selected books to reader storage…"
        };
        let task = move || {
            let send_one = |id| {
                if let Some(m) = &model {
                    folder::send_mounted(&dir, &lib, id, &m.profile, m.storage)
                } else {
                    folder::send_to_folder(&dir, &lib, id)
                }
            };
            let (msg, level) = if single_selected {
                let sent = send_one(send_targets[0].0).map_err(|e| e.to_string())?;
                (
                    format!("Sent “{}”.", sent.title),
                    crate::theme::StatusLevel::Success,
                )
            } else {
                send_books(&send_targets, "reader storage", send_one)
            };
            let books = mounted_books_for(&dir, model.as_ref()).map_err(|e| e.to_string())?;
            Ok(Update::Folder(dir, books, model, msg, level))
        };
        if single_selected {
            self.device_send(
                move || mounted_send_formats(formats_model.as_ref()),
                convert::SendTarget::Mounted,
                label,
                task,
            );
        } else {
            self.device_send_batch(
                ids,
                move || mounted_send_formats(formats_model.as_ref()),
                convert::SendTarget::Mounted,
                label,
                task,
            );
        }
    }
    fn eject_mounted_folder(&mut self) {
        let Some(root) = self.devices.folder.clone() else {
            return;
        };
        let label = self
            .devices
            .model
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| root.display().to_string());
        self.run("Ejecting reader…", move || {
            bindery_devices::eject_mounted(&root).map_err(|e| e.to_string())?;
            Ok(Update::FolderEjected(format!("Ejected {label}.")))
        });
    }
    fn update_mounted_metadata(&mut self) {
        let (Some(dir), Some(lib), Some(library)) = (
            self.devices.folder.clone(),
            self.root(),
            self.library.as_ref(),
        ) else {
            return;
        };
        let book_ids: Vec<i64> = library.books.iter().map(|b| b.id).collect();
        let model = self.devices.model.clone();
        let current_books = self.devices.books.clone();
        self.run("Syncing metadata to reader…", move || {
            let profile = match &model {
                Some(m) => (*m.profile).clone(),
                None => folder::Profile::folder(),
            };
            let updated_cache = folder::update_mounted_metadata(&dir, &lib, &profile, &book_ids)
                .map_err(|e| e.to_string())?;
            let kobo_missing_main = profile.kobo()
                && model
                    .as_ref()
                    .is_some_and(|m| m.storage == folder::Storage::CardA)
                && profile.main_storage.is_none();
            let kobo_updated = if profile.kobo() && !kobo_missing_main {
                let kobo_root = profile.main_storage.as_deref().unwrap_or(&dir);
                let storage = model.as_ref().map(|m| m.storage);
                let report = bindery_devices::kobo_metadata::sync_for_device(
                    kobo_root,
                    &lib,
                    &current_books,
                    &profile.config,
                    storage,
                )
                .map_err(|e| e.to_string())?;
                let shelves = bindery_devices::kobo_shelves::sync_all_for_device(
                    kobo_root,
                    profile.usb_product,
                    &lib,
                    &current_books,
                    &profile.config,
                    storage,
                )
                .map_err(|e| e.to_string())?;
                Some((report.updated, shelves))
            } else {
                None
            };
            let books = mounted_books_for(&dir, model.as_ref()).map_err(|e| e.to_string())?;
            let target = if model.is_some() { "your reader" } else { "the folder" };
            let msg = if kobo_missing_main {
                format!(
                    "Synced cache metadata for {} on your Kobo SD card. Connect the main Kobo drive to sync Kobo database metadata and shelves.",
                    crate::theme::plural(updated_cache, "book", "books")
                )
            } else {
                match kobo_updated {
                    Some((kobo, shelves)) if shelves > 0 => {
                        format!(
                            "Synced metadata for {} on {target} ({kobo} in Kobo database, {}).",
                            crate::theme::plural(updated_cache, "book", "books"),
                            crate::theme::plural(shelves, "shelf change", "shelf changes")
                        )
                    }
                    Some((kobo, _)) => {
                        format!(
                            "Synced metadata for {} on {target} ({kobo} in Kobo database).",
                            crate::theme::plural(updated_cache, "book", "books")
                        )
                    }
                    None => format!(
                        "Synced metadata for {} on {target}.",
                        crate::theme::plural(updated_cache, "book", "books")
                    ),
                }
            };
            let level = if kobo_missing_main
                || (updated_cache == 0 && kobo_updated.is_none_or(|(k, s)| k == 0 && s == 0))
            {
                crate::theme::StatusLevel::Info
            } else {
                crate::theme::StatusLevel::Success
            };
            Ok(Update::Folder(dir, books, model, msg, level))
        });
    }
    fn receive_device_book(
        &mut self,
        tx: &mut Tx,
        import: bool,
        spec: ReceiveBookSpec,
        still_connected: impl FnOnce(&State) -> bool + 'static,
        transfer: impl FnOnce(&Path) -> Result<PathBuf, String> + Send + 'static,
    ) {
        let ReceiveBookSpec {
            file_name,
            dialog_title,
            import_label,
            save_label,
            import_success,
        } = spec;
        if import {
            let Some(root) = self.root() else { return };
            self.run(import_label, move || {
                let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
                let local = temp.path().join(&file_name);
                let staged = transfer(&local)?;
                import_staged_device_book(&root, &staged, import_success)
            });
        } else {
            tx.save_file(
                FileDialogOptions {
                    file_name: Some(file_name),
                    ..dialog(dialog_title)
                },
                move |s: &mut State, answer, _| {
                    if s.busy || !still_connected(s) {
                        return;
                    }
                    if let Some(dest) = s.picked(answer) {
                        let library = s.root();
                        s.run(save_label, move || {
                            let dest =
                                crate::actions::export_destination(library.as_deref(), &dest)?;
                            transfer(&dest)?;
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
    fn receive_mounted(&mut self, tx: &mut Tx, import: bool) {
        let (Some(folder), Some(book)) = (
            self.devices.folder.clone(),
            self.devices
                .mounted_selected
                .and_then(|i| self.devices.books.get(i))
                .cloned(),
        ) else {
            return;
        };
        let mut name = safe_remote_filename(&book.path);
        if book.path.starts_with(".kobo/kepub/") && Path::new(&book.path).extension().is_none() {
            name.push_str(".kepub.epub");
        }
        let guard_folder = folder.clone();
        let rel = book.path;
        self.receive_device_book(
            tx,
            import,
            ReceiveBookSpec {
                file_name: name,
                dialog_title: "Save reader book",
                import_label: "Adding book from reader…",
                save_label: "Saving reader book…",
                import_success: format!("Added “{}”.", book.title),
            },
            move |s| s.devices.folder.as_ref() == Some(&guard_folder),
            move |dest| {
                let source = resolve_mounted_source(&folder, &rel)?;
                if import {
                    bindery_devices::stage_mounted(&source, dest).map_err(|e| e.to_string())
                } else {
                    crate::actions::save_file_copy(None, &source, dest)?;
                    Ok(dest.to_path_buf())
                }
            },
        );
    }
    fn send_wireless(&mut self, metadata_only: bool) {
        let (Some(w), Some(root), Some(id)) = (&self.devices.wireless, self.root(), self.selected)
        else {
            return;
        };
        let formats = self.devices.accepted.clone();
        let connection = w.connection.clone();
        let accepted = formats.clone();
        let send = move || {
            if metadata_only {
                let book = TransferBook::from_wireless_library(&root, id, &formats)
                    .or_else(|_| TransferBook::from_wireless_metadata(&root, id))
                    .map_err(|e| e.to_string())?;
                connection
                    .update_metadata(book)
                    .map_err(|e| e.to_string())?;
                return Ok(Update::Notice(
                    "Updated details on the wireless reader.".into(),
                    crate::theme::StatusLevel::Success,
                ));
            }
            let book = TransferBook::from_wireless_library(&root, id, &formats)
                .map_err(|e| e.to_string())?;
            connection.send(book).map_err(|e| e.to_string())?;
            Ok(Update::Notice(
                "Sent book to wireless reader.".into(),
                crate::theme::StatusLevel::Success,
            ))
        };
        if metadata_only {
            self.run("Updating book details…", send);
        } else {
            self.device_send(
                move || Ok(accepted),
                convert::SendTarget::Wireless,
                "Sending book to reader…",
                send,
            );
        }
    }
    fn send_selected_wireless(&mut self) {
        let (Some(w), Some(root)) = (&self.devices.wireless, self.root()) else {
            return;
        };
        let ids = self.selected_book_ids();
        if ids.is_empty() {
            return;
        }
        let formats = self.devices.accepted.clone();
        let connection = w.connection.clone();
        let send_targets = self.book_send_targets(&ids);
        let accepted = formats.clone();
        self.device_send_batch(
            &ids,
            move || Ok(accepted),
            convert::SendTarget::Wireless,
            "Sending selected books to wireless reader…",
            move || {
                let mut batch = Vec::new();
                let mut errors = Vec::new();
                for (id, title) in send_targets {
                    match TransferBook::from_wireless_library(&root, id, &formats) {
                        Ok(book) => batch.push(book),
                        Err(e) => {
                            errors.push(format!("{}: {e}", crate::book_error_label(id, &title)))
                        }
                    }
                }
                let mut sent = 0usize;
                if !batch.is_empty() {
                    let count = batch.len();
                    match connection.send_batch(batch) {
                        Ok(()) => sent = count,
                        Err(e) => {
                            sent = bindery_devices::wireless::partial_sent(&e);
                            errors.push(e.to_string());
                        }
                    }
                }
                let (msg, level) = if errors.is_empty() {
                    (
                        format!(
                            "Sent {} to wireless reader.",
                            crate::theme::plural(sent, "book", "books")
                        ),
                        crate::theme::StatusLevel::Success,
                    )
                } else {
                    (
                        format!(
                            "Sent {} ({}: {}).",
                            crate::theme::plural(sent, "book", "books"),
                            crate::theme::plural(errors.len(), "error", "errors"),
                            errors.join("; ")
                        ),
                        crate::theme::StatusLevel::Error,
                    )
                };
                Ok(Update::Notice(msg, level))
            },
        );
    }
    fn delete_wireless(&mut self) {
        if !self.devices.confirm_delete {
            return;
        }
        self.devices.confirm_delete = false;
        let Some(book) = self
            .devices
            .selected
            .and_then(|i| self.devices.remote.get(i))
        else {
            return;
        };
        let Some(w) = &self.devices.wireless else {
            return;
        };
        let connection = w.connection.clone();
        let path = book.path.clone();
        self.run("Removing selected book from reader…", move || {
            connection.delete(path).map_err(|e| e.to_string())?;
            Ok(Update::Notice(
                "Removed selected book from reader.".into(),
                crate::theme::StatusLevel::Success,
            ))
        });
    }
    fn receive_wireless(&mut self, tx: &mut Tx, import: bool) {
        let Some(book) = self
            .devices
            .selected
            .and_then(|i| self.devices.remote.get(i))
            .cloned()
        else {
            return;
        };
        let Some(w) = &self.devices.wireless else {
            return;
        };
        let connection = w.connection.clone();
        let expected_gen = self.devices.generation;
        let name = safe_remote_filename(&book.path);
        let remote = book.path;
        self.receive_device_book(
            tx,
            import,
            ReceiveBookSpec {
                file_name: name,
                dialog_title: "Save a book from your reader",
                import_label: "Adding book from reader…",
                save_label: "Receiving book…",
                import_success: format!("Added “{}”.", book.title),
            },
            move |s| s.devices.generation == expected_gen && s.devices.reader.is_some(),
            move |dest| {
                connection
                    .download(remote, dest.to_path_buf())
                    .map_err(|e| e.to_string())?;
                Ok(dest.to_path_buf())
            },
        );
    }
}

fn wireless_address_bar(w: &Wireless, copy: &rune_kit::CopyButtonState, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let address_bar =
        if let Some(primary_address) = w.addresses.first().map(|ip| format!("{ip}:{}", w.port)) {
            let addresses = w
                .addresses
                .iter()
                .map(|ip| format!("{ip}:{}", w.port))
                .collect::<Vec<_>>()
                .join(", ");
            let copy_addr = rune_kit::CopyButton::new(primary_address)
                .bind(copy, |s: &mut State| &mut s.devices.wireless_copy)
                .label("Copy wireless address")
                .copied_label("Copied")
                .help("Copy wireless address")
                .copied_help("Address copied")
                .build(kit)
                .key("wireless-copy-address");
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    muted(format!("Connect from your reader to {addresses}"), p)
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                )
                .child(copy_addr)
        } else {
            row().w_full().center_y().child(
                muted(
                    format!(
                        "Listening on port {} (no active IPv4 network address found)",
                        w.port
                    ),
                    p,
                )
                .grow(1.)
                .min_w(0.)
                .wrap_anywhere(),
            )
        };
    crate::theme::inset_panel(p).child(address_bar)
}

fn format_wireless_storage_notice(total: u64, free: u64) -> String {
    if total == 0 {
        format!("{} free on the reader.", crate::ui::format_file_size(free))
    } else {
        format!(
            "{} free of {} on the reader.",
            crate::ui::format_file_size(free),
            crate::ui::format_file_size(total)
        )
    }
}

fn wireless_reader_actions(s: &State, visible_selected: bool, p: Palette) -> El {
    let d = &s.devices;
    let can_send_book = !s.busy && s.book().is_some_and(|b| !b.formats.is_empty());
    let mut actions = row()
        .key("wireless-reader-actions")
        .gap(8.)
        .flex_wrap()
        .child(filled_button(
            "send-wireless",
            "Send selected book",
            p,
            can_send_book,
            |s, _| s.send_wireless(false),
        ));
    if s.selected_books.len() >= 2 {
        actions = actions.child(tonal_button(
            "wireless-send-selected",
            &format!("Send {} selected books", s.selected_books.len()),
            p,
            !s.busy && s.any_selected_book_has_formats(),
            |s, _| s.send_selected_wireless(),
        ));
    }
    let can_sync_wireless =
        can_send_book || (!s.busy && s.book().is_some_and(|b| d.book_on_wireless(b)));
    actions = actions
        .child(tonal_button(
            "wireless-update-metadata",
            "Sync book details",
            p,
            can_sync_wireless,
            |s, _| s.send_wireless(true),
        ))
        .child(button(
            "wireless-storage",
            "Check storage",
            p,
            !s.busy,
            |s, _| {
                let Some(w) = &s.devices.wireless else { return };
                let c = w.connection.clone();
                s.run("Checking reader storage…", move || {
                    let (total, free) = c.storage().map_err(|e| e.to_string())?;
                    Ok(Update::Notice(
                        format_wireless_storage_notice(total, free),
                        crate::theme::StatusLevel::Success,
                    ))
                })
            },
        ))
        .child(button("wireless-refresh", "Refresh", p, !s.busy, |s, _| {
            let Some(w) = &s.devices.wireless else { return };
            let c = w.connection.clone();
            s.run("Refreshing reader…", move || {
                c.refresh().map_err(|e| e.to_string())?;
                Ok(Update::Notice(
                    "Reader refreshed.".into(),
                    crate::theme::StatusLevel::Success,
                ))
            })
        }));
    if visible_selected {
        actions = actions
            .child(button(
                "wireless-download",
                "Save copy…",
                p,
                !s.busy,
                |s, tx| s.receive_wireless(tx, false),
            ))
            .child(tonal_button(
                "wireless-import",
                "Add to library",
                p,
                !s.busy && s.library.is_some(),
                |s, tx| s.receive_wireless(tx, true),
            ));
    }
    actions
}

fn wireless_reader_manage(s: &State, name: &str, visible_selected: bool, p: Palette) -> El {
    let d = &s.devices;
    let mut manage = row()
        .key("wireless-reader-manage")
        .gap(8.)
        .flex_wrap()
        .child(button(
            "wireless-eject",
            "Eject reader",
            p,
            !s.busy,
            |s, _| {
                let Some(w) = &s.devices.wireless else { return };
                let connection = w.connection.clone();
                s.run("Ejecting reader…", move || {
                    connection.eject().map_err(|e| e.to_string())?;
                    Ok(Update::Notice(
                        "Reader ejected.".into(),
                        crate::theme::StatusLevel::Success,
                    ))
                });
            },
        ));
    if d.wireless_rename.is_none() {
        let current_name = name.to_owned();
        manage = manage.child(button(
            "wireless-rename",
            "Rename device",
            p,
            !s.busy,
            move |s, _| {
                s.devices.wireless_rename = Some(TextEdit::new(current_name.clone()));
            },
        ));
    }
    if visible_selected && !d.confirm_delete {
        manage = manage.child(danger_button(
            "wireless-delete",
            "Remove from reader…",
            p,
            !s.busy,
            false,
            |s, _| s.devices.confirm_delete = true,
        ));
    }
    manage
}

fn wireless_rename_panel(busy: bool, edit: &TextEdit, p: Palette) -> El {
    storage_rename_row(
        StorageRenameSpec {
            row_key: "wireless-rename-row",
            input_key: "wireless-device-name",
            cancel_key: "wireless-cancel-name",
            save_key: "wireless-save-name",
            label: "Device name",
            placeholder: "Device name…",
            edit,
            busy,
            p,
        },
        |s: &mut State| {
            s.devices
                .wireless_rename
                .as_mut()
                .unwrap_or(&mut s.scratch_edit)
        },
        |s, _| s.devices.wireless_rename = None,
        |s, _| {
            let (Some(w), Some(edit)) = (&s.devices.wireless, s.devices.wireless_rename.as_ref())
            else {
                return;
            };
            let new_name = edit.text.trim().to_owned();
            if new_name.is_empty() {
                return;
            }
            let connection = w.connection.clone();
            s.run("Renaming wireless device…", move || {
                connection
                    .rename_device(new_name.clone())
                    .map_err(|e| e.to_string())?;
                Ok(Update::WirelessRenamed(new_name))
            });
        },
    )
}

fn wireless_book_list(s: &State, needle: &str, p: Palette) -> Vec<El> {
    let kit = crate::theme::kit_ref(p);
    let d = &s.devices;
    let w_rows: Vec<(usize, &DeviceBook)> = d
        .remote
        .iter()
        .enumerate()
        .filter(|(_, b)| device_book_matches_filter(b, needle, false))
        .collect();
    let (filter_el, empty_el) = device_book_filter_and_empty(
        DeviceBookFilterSpec {
            filter: &d.wireless_filter,
            total: d.remote.len(),
            shown: w_rows.len(),
            input_key: "wireless-book-filter",
            input_label: "Filter wireless books",
            empty_key: "wireless-empty",
            empty_msg: "No books on this reader yet.",
            no_matches_key: "wireless-no-matches",
            no_matches_msg: "No matching books on this reader.",
            clear_key: "wireless-clear-filter",
            busy: s.busy,
            p,
        },
        |s: &mut State| &mut s.devices.wireless_filter,
    );
    let mut items = Vec::new();
    if let Some(el) = filter_el {
        items.push(el);
    }
    for (i, b) in w_rows {
        let selected = d.selected == Some(i);
        let authors = b.authors.join(" & ");
        let mut row_el = rune_kit::SidebarRow::new(&b.title)
            .selected(selected)
            .on_select(move |s: &mut State, _| {
                if !s.busy {
                    s.devices.selected = Some(i);
                    s.devices.confirm_delete = false;
                }
            });
        if !authors.is_empty() {
            row_el = row_el.subtitle(authors);
        }
        items.push(row_el.build(kit).key(format!("reader-book-{i}")));
    }
    if let Some(el) = empty_el {
        items.push(el);
    }
    items
}

fn wireless_active_body(s: &State, w: &Wireless, p: Palette) -> El {
    let d = &s.devices;
    let mut active = col()
        .key("wireless-active-body")
        .w_full()
        .gap(12.)
        .child(wireless_address_bar(w, &d.wireless_copy, p));
    if d.password.text.is_empty() {
        active = active.child(
            muted(
                "No password is set. Stop the wireless connection to set one before using a shared network.",
                p,
            )
            .key("wireless-no-password"),
        );
    }
    if let Some(warning) = &w.advertisement_warning {
        active = active.child(crate::theme::reader_warning(warning, p).key("wireless-adv-warning"));
    }
    if let Some(name) = &d.reader {
        let w_needle = d.wireless_filter.text.trim().to_lowercase();
        let visible_wireless_sel = d
            .selected
            .and_then(|i| d.remote.get(i))
            .filter(|b| device_book_matches_filter(b, &w_needle, false));
        active = active
            .child(
                row()
                    .key("wireless-reader-header")
                    .w_full()
                    .center_y()
                    .flex_wrap()
                    .gap(8.)
                    .child(crate::theme::title_sm(name, p).min_w(0.).truncate())
                    .child(badge(
                        crate::theme::plural(d.remote.len(), "book", "books"),
                        BadgeTone::Neutral,
                        p,
                    )),
            )
            .child(wireless_reader_actions(
                s,
                visible_wireless_sel.is_some(),
                p,
            ))
            .child(wireless_reader_manage(
                s,
                name,
                visible_wireless_sel.is_some(),
                p,
            ));
        if let Some(edit) = &d.wireless_rename {
            active = active.child(wireless_rename_panel(s.busy, edit, p));
        }
        if d.confirm_delete
            && let Some(book) = visible_wireless_sel
        {
            active = active.child(
                crate::theme::confirmation(
                    format!("Remove “{}” from reader?", book.title),
                    button("wireless-cancel-delete", "Cancel", p, true, |s, _| {
                        s.devices.confirm_delete = false
                    }),
                    danger_button(
                        "wireless-confirm-delete",
                        "Remove",
                        p,
                        !s.busy,
                        true,
                        |s, _| s.delete_wireless(),
                    ),
                    p,
                )
                .key("wireless-confirm-delete-box"),
            );
        }
        for child in wireless_book_list(s, &w_needle, p) {
            active = active.child(child);
        }
    } else {
        active = active.child(
            muted(
                "Waiting for a wireless reader (KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro, etc.) to connect…",
                p,
            )
            .key("wireless-waiting"),
        );
    }
    active.child(row().key("wireless-stop-row").child(danger_button(
        "stop-wireless",
        "Stop wireless connection",
        p,
        !s.busy,
        false,
        |s, _| {
            s.devices.disconnect();
            s.sync_on_device_filter();
        },
    )))
}

fn wireless_idle_body(s: &State, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let d = &s.devices;
    let network_fields = col().w_full().pt(8.).gap(12.).child(
        row()
            .w_full()
            .gap(8.)
            .items_start()
            .flex_wrap()
            .child(
                Field::new()
                    .label("Listen address")
                    .control(text_field(
                        &d.bind,
                        "wireless-bind",
                        "Listen address",
                        "0.0.0.0",
                        p,
                        !s.busy,
                        |s: &mut State| &mut s.devices.bind,
                    ))
                    .build(kit)
                    .grow(2.)
                    .min_w(160.),
            )
            .child(
                Field::new()
                    .label("Port (0 = auto)")
                    .control(
                        NumberField::new(&d.port)
                            .label("Port")
                            .placeholder("0")
                            .integer()
                            .range(0.0..=65535.0)
                            .allow_empty(false)
                            .step(1.0)
                            .width(None)
                            .caret_color(p.primary)
                            .disabled(s.busy)
                            .on_edit(|s: &mut State| &mut s.devices.port)
                            .build(kit)
                            .key("wireless-port"),
                    )
                    .build(kit)
                    .w(140.),
            ),
    );
    col()
        .key("wireless-idle-body")
        .w_full()
        .gap(12.)
        .child(
            Field::new()
                .label("Password (optional)")
                .control(text_field(
                    &d.password,
                    "wireless-password",
                    "Wireless pairing password",
                    "Optional",
                    p,
                    !s.busy,
                    |s: &mut State| &mut s.devices.password,
                ))
                .build(kit),
        )
        .child(
            Collapsible::new("Network settings", d.network_settings_open)
                .arrow_always()
                .arrow_end()
                .on_toggle(|s: &mut State| {
                    s.devices.network_settings_open = !s.devices.network_settings_open
                })
                .child(network_fields)
                .build(kit)
                .key("wireless-network-settings"),
        )
        .child(row().child(filled_button(
            "wireless-device",
            "Start wireless connection",
            p,
            !s.busy && s.library.is_some(),
            |s, _| {
                if let Err(e) = s.start_wireless(false) {
                    s.set_error(e);
                }
            },
        )))
}

fn wireless_card(s: &State, p: Palette) -> El {
    let d = &s.devices;
    let (wireless_status, wireless_tone) = if d.reader.is_some() {
        ("Connected", BadgeTone::Success)
    } else if d.wireless.is_some() {
        ("Listening", BadgeTone::Primary)
    } else {
        ("Offline", BadgeTone::Subtle)
    };
    let mut card_el = card(p)
        .key("device-card-wireless")
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(heading("Wireless reader", 18., p).grow(1.))
                .child(badge(wireless_status, wireless_tone, p)),
        )
        .child(row().child(crate::theme::switch_control(
            "wireless-autostart",
            "Start at launch",
            d.wireless_autostart,
            p,
            !s.busy,
            |s| s.toggle_wireless_startup(),
        )))
        .child(if let Some(w) = &d.wireless {
            wireless_active_body(s, w, p)
        } else {
            wireless_idle_body(s, p)
        });
    if !d.status.is_empty() {
        card_el = card_el.child(
            muted(&d.status, p)
                .key("wireless-status")
                .w_full()
                .min_w(0.)
                .wrap_anywhere(),
        );
    }
    card_el
}

fn folder_driver_settings(s: &State, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let Some(ed) = &s.devices.driver_editor else {
        return row().key("device-driver-open-row").child(button(
            "driver-settings-open",
            "Transfer settings…",
            p,
            !s.busy,
            |s, _| {
                let profile = s
                    .devices
                    .model
                    .as_ref()
                    .map(|m| (*m.profile).clone())
                    .unwrap_or_else(folder::Profile::folder);
                match DriverEditor::open(&profile) {
                    Ok(ed) => s.devices.driver_editor = Some(ed),
                    Err(e) => s.set_error(e.to_string()),
                }
            },
        ));
    };
    let driver_name = s
        .devices
        .model
        .as_ref()
        .map(|m| m.name.as_str())
        .unwrap_or("Folder");

    let mut format_switches = row().w_full().gap(12.).flex_wrap();
    for ext in &ed.available_formats {
        let on = ed.selected_formats.contains(ext);
        let ext_owned = ext.clone();
        format_switches = format_switches.child(crate::theme::switch_control(
            format!("driver-fmt-{ext}"),
            ext.to_uppercase(),
            on,
            p,
            !s.busy,
            move |s| {
                if let Some(ed) = s.devices.driver_editor.as_mut()
                    && !ed.selected_formats.remove(&ext_owned)
                {
                    ed.selected_formats.insert(ext_owned.clone());
                }
            },
        ));
    }

    let supports_subdirs = ed.prefs.supports_subdirs;
    let layout_labels: &[&str] = if supports_subdirs {
        &["Author / Title", "Title - Author", "Custom"]
    } else {
        &["Title - Author", "Custom"]
    };
    let layout_control = crate::ui::segmented_control(
        "driver-layout",
        "Folder layout",
        layout_labels,
        ed.layout.index(supports_subdirs),
        p,
        !s.busy,
        move |s, idx, _| {
            if let Some(ed) = s.devices.driver_editor.as_mut() {
                ed.layout = DriverLayout::from_index(idx, supports_subdirs);
                ed.layout_dirty = true;
                if ed.layout != DriverLayout::Custom {
                    let next = ed.resolved_template();
                    ed.template = TextEdit::new(next);
                }
            }
        },
    );

    let mut box_el = crate::theme::inset_panel(p)
        .key("device-driver-editor")
        .child(crate::theme::title_sm(format!("Transfer settings ({driver_name})"), p).wrap())
        .child(
            Field::new()
                .label("Accepted formats")
                .control(format_switches)
                .build(kit)
                .key("driver-formats-box"),
        )
        .child(
            Field::new()
                .label("Folder layout")
                .control(row().child(layout_control))
                .build(kit)
                .key("driver-layout-box"),
        );

    if ed.layout == DriverLayout::Custom {
        let placeholder = DRIVER_LAYOUT_PRESETS[usize::from(!supports_subdirs)];
        box_el = box_el.child(
            Field::new()
                .label("Save template")
                .control(
                    crate::theme::text_input_control(
                        &ed.template,
                        "Save template",
                        placeholder,
                        p,
                        !s.busy,
                        |s: &mut State| {
                            if let Some(ed) = s.devices.driver_editor.as_mut() {
                                &mut ed.template
                            } else {
                                &mut s.scratch_edit
                            }
                        },
                    )
                    .on_change(|s: &mut State, _| {
                        if let Some(ed) = s.devices.driver_editor.as_mut() {
                            ed.layout_dirty = true;
                        }
                    })
                    .build(kit)
                    .key("driver-template"),
                )
                .build(kit)
                .key("driver-template-box"),
        );
    }

    if let Some(kobo) = ed.kobo {
        let mut kobo_row = row().w_full().gap(12.).flex_wrap();
        if let Some(kepubify) = kobo.kepubify {
            kobo_row = kobo_row.child(crate::theme::switch_control(
                "driver-kobo-kepubify",
                "Convert EPUB to Kobo format (KEPUB)",
                kepubify,
                p,
                !s.busy,
                |s| {
                    if let Some(k) = s
                        .devices
                        .driver_editor
                        .as_mut()
                        .and_then(|ed| ed.kobo.as_mut())
                        && let Some(v) = k.kepubify.as_mut()
                    {
                        *v = !*v;
                    }
                },
            ));
        }
        kobo_row = kobo_row.child(crate::theme::switch_control(
            "driver-kobo-covers",
            "Upload book covers",
            kobo.upload_covers,
            p,
            !s.busy,
            |s| {
                if let Some(k) = s
                    .devices
                    .driver_editor
                    .as_mut()
                    .and_then(|ed| ed.kobo.as_mut())
                {
                    k.upload_covers = !k.upload_covers;
                }
            },
        ));
        box_el = box_el
            .child(crate::ui::section("Kobo options", p).key("driver-kobo-section"))
            .child(kobo_row.key("driver-kobo-row"));
    }

    box_el.child(
        row()
            .key("driver-actions-row")
            .gap(8.)
            .child(button("driver-cancel", "Cancel", p, !s.busy, |s, _| {
                s.devices.driver_editor = None;
            }))
            .child(filled_button(
                "driver-save",
                "Save settings",
                p,
                !s.busy,
                |s, _| {
                    let Some((next, kobo)) =
                        s.devices.driver_editor.as_ref().map(DriverEditor::prepared)
                    else {
                        return;
                    };
                    s.run("Saving transfer settings…", move || {
                        next.save().map_err(|e| e.to_string())?;
                        if let Some(kobo) = kobo {
                            if let Some(kepubify) = kobo.kepubify {
                                bindery_devices::kobo_send::Settings::set_kepubify(kepubify)
                                    .map_err(|e| e.to_string())?;
                            }
                            bindery_devices::kobo_covers::Preferences::set_upload_covers(
                                kobo.legacy,
                                kobo.upload_covers,
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        Ok(Update::DriverPrefsSaved)
                    });
                },
            )),
    )
}

fn selected_book_row(title: &str, p: Palette) -> El {
    rune_kit::DescriptionList::new()
        .item_el(
            "Selected book:",
            muted(title, p).min_w(0.).w_full().truncate().help(title),
        )
        .build(crate::theme::kit_ref(p))
}

fn mounted_device_actions(s: &State, dest_kind: &str, p: Palette) -> El {
    let d = &s.devices;
    let mut device_actions = row()
        .key("mounted-device-actions")
        .gap(8.)
        .flex_wrap()
        .child(tonal_button(
            "mounted-update-metadata",
            &format!("Sync metadata to {dest_kind}"),
            p,
            !s.busy && s.library.is_some(),
            |s, _| s.update_mounted_metadata(),
        ));
    if d.model.is_some() {
        if d.storage_edit.is_none() {
            device_actions = device_actions.child(button(
                "mounted-rename",
                "Rename storage",
                p,
                !s.busy,
                |s, _| {
                    s.devices.storage_edit =
                        s.devices.model.as_ref().map(|m| TextEdit::new(&m.name));
                },
            ));
        }
        device_actions = device_actions.child(button(
            "mounted-eject",
            "Eject reader",
            p,
            !s.busy,
            |s, _| s.eject_mounted_folder(),
        ));
    }
    let close_label = if d.model.is_some() {
        "Disconnect reader"
    } else {
        "Close folder"
    };
    let closed_notice = if d.model.is_some() {
        "Disconnected reader."
    } else {
        "Closed folder."
    };
    device_actions.child(button(
        "mounted-disconnect",
        close_label,
        p,
        !s.busy,
        move |s, _| {
            s.devices.disconnect_folder();
            s.sync_on_device_filter();
            s.set_info(closed_notice);
        },
    ))
}

fn mounted_send_section(s: &State, dest_kind: &str, p: Palette) -> Vec<El> {
    if s.book().is_none() && s.selected_books.len() < 2 {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut send_row = row().key("mounted-send-row").w_full().gap(8.).flex_wrap();
    if let Some(b) = s.book() {
        items.push(selected_book_row(&b.title, p).key("mounted-selected-book"));
        send_row = send_row.child(filled_button(
            "send",
            &format!("Send to {dest_kind}"),
            p,
            !s.busy && !b.formats.is_empty(),
            |s, _| {
                if let Some(id) = s.selected {
                    s.send_folder_books(&[id], true);
                }
            },
        ));
    }
    if s.selected_books.len() >= 2 {
        send_row = send_row.child(tonal_button(
            "send-selected-folder",
            &format!("Send {} selected books", s.selected_books.len()),
            p,
            !s.busy && s.any_selected_book_has_formats(),
            |s, _| {
                let ids = s.selected_book_ids();
                s.send_folder_books(&ids, false);
            },
        ));
    }
    items.push(send_row);
    items
}

fn mounted_kobo_metadata(info: &bindery_devices::kobo_catalogue::KoboBook, p: Palette) -> Vec<El> {
    let mut rows = Vec::new();
    for (key, label) in [
        ("Series", "Series"),
        ("SeriesNumber", "Number"),
        ("Subtitle", "Subtitle"),
        ("Publisher", "Publisher"),
        ("Language", "Language"),
        ("ISBN", "ISBN"),
        ("StorePages", "Pages"),
        ("StoreWordCount", "Words"),
        ("DateCreated", "Publication date"),
        ("Description", "Description"),
    ] {
        if let Some(v) = info.metadata.get(key).filter(|s| !s.is_empty()) {
            let value = match key {
                "Description" => crate::ui::strip_html_description(v),
                "DateCreated" => bindery_catalogue::display_date(v),
                _ => v.clone(),
            };
            if !value.is_empty() {
                rows.push((label.to_owned(), value));
            }
        }
    }
    let mut items = Vec::new();
    if !rows.is_empty() {
        items.push(crate::theme::metadata_list(rows, p).key("mounted-kobo-meta"));
    }
    if !info.available_file {
        items.push(
            muted("This catalogue entry has no single book file to copy.", p)
                .key("mounted-kobo-no-file"),
        );
    }
    items
}

fn mounted_selection_controls(
    s: &State,
    folder: &Path,
    selected: Option<&DeviceBook>,
    dest_kind: &str,
    p: Palette,
) -> Vec<El> {
    let d = &s.devices;
    let mut items = Vec::new();
    let can_copy = selected.is_some_and(|b| b.kobo.as_ref().is_none_or(|k| k.available_file));
    let removable = selected.filter(|book| {
        book.kobo
            .as_ref()
            .is_none_or(|k| k.sideloaded && k.available_file)
    });
    let confirm_path = removable.map(|book| (book, folder.join(&book.path)));
    let confirming = confirm_path
        .as_ref()
        .is_some_and(|(_, path)| d.confirm_mounted.as_ref() == Some(path));
    if can_copy || (confirm_path.is_some() && !confirming) {
        let mut book_actions = row()
            .key("mounted-book-actions")
            .w_full()
            .gap(8.)
            .flex_wrap();
        if can_copy {
            book_actions = book_actions
                .child(button(
                    "mounted-save",
                    "Save copy…",
                    p,
                    !s.busy,
                    |s, tx| s.receive_mounted(tx, false),
                ))
                .child(tonal_button(
                    "mounted-import",
                    "Add to library",
                    p,
                    !s.busy && s.library.is_some(),
                    |s, tx| s.receive_mounted(tx, true),
                ));
        }
        if let Some((_, path)) = &confirm_path
            && !confirming
        {
            let path = path.clone();
            book_actions = book_actions.child(danger_button(
                "mounted-remove",
                &format!("Remove from {dest_kind}…"),
                p,
                !s.busy,
                false,
                move |s, _| s.devices.confirm_mounted = Some(path.clone()),
            ));
        }
        items.push(book_actions);
    }
    if let Some((book, _)) = confirm_path
        && confirming
    {
        items.push(
            crate::theme::confirmation(
                format!("Remove “{}” from {dest_kind}?", book.title),
                button("mounted-keep", "Cancel", p, !s.busy, |s, _| {
                    s.devices.confirm_mounted = None
                }),
                danger_button(
                    "mounted-confirm-remove",
                    "Remove",
                    p,
                    !s.busy,
                    true,
                    |s, _| s.remove_mounted(),
                ),
                p,
            )
            .key("mounted-confirm-remove-box"),
        );
    }
    items
}

fn mounted_book_list(s: &State, needle: &str, p: Palette) -> Vec<El> {
    let kit = crate::theme::kit_ref(p);
    let d = &s.devices;
    let m_rows: Vec<(usize, &DeviceBook)> = d
        .books
        .iter()
        .enumerate()
        .filter(|(_, b)| device_book_matches_filter(b, needle, true))
        .collect();
    let (filter_el, empty_el) = device_book_filter_and_empty(
        DeviceBookFilterSpec {
            filter: &d.mounted_filter,
            total: d.books.len(),
            shown: m_rows.len(),
            input_key: "mounted-book-filter",
            input_label: "Filter reader books",
            empty_key: "mounted-empty",
            empty_msg: "No books found in this folder or reader.",
            no_matches_key: "mounted-no-matches",
            no_matches_msg: "No matching books found.",
            clear_key: "mounted-clear-filter",
            busy: s.busy,
            p,
        },
        |s: &mut State| &mut s.devices.mounted_filter,
    );
    let mut items = Vec::new();
    if let Some(el) = filter_el {
        items.push(el);
    }
    for (i, b) in m_rows {
        let chosen = d.mounted_selected == Some(i);
        let mut row_el = rune_kit::SidebarRow::new(&b.title)
            .subtitle(&b.path)
            .selected(chosen)
            .on_select(move |s: &mut State, _| {
                if !s.busy {
                    s.devices.mounted_selected = Some(i);
                    s.devices.confirm_mounted = None;
                }
            });
        if !b.collections.is_empty() {
            let first: String = b.collections[0].chars().take(18).collect();
            let first = if b.collections[0].chars().count() > 18 {
                format!("{first}…")
            } else {
                first
            };
            let badge_text = if b.collections.len() > 1 {
                format!("{first} +{}", b.collections.len() - 1)
            } else {
                first
            };
            row_el = row_el.badge(badge_text);
        }
        let help_text = if b.collections.is_empty() {
            b.path.clone()
        } else {
            format!("{} — Shelves: {}", b.path, b.collections.join(", "))
        };
        items.push(
            row_el
                .build(kit)
                .help(help_text)
                .key(format!("mounted-book-{i}")),
        );
    }
    if let Some(el) = empty_el {
        items.push(el);
    }
    items
}

fn folder_card(s: &State, p: Palette) -> El {
    let d = &s.devices;
    let mut card_el = card(p)
        .key("device-card-folder")
        .child(heading("USB e-reader drive or local folder", 18., p))
        .child(muted(
            "Connect a USB e-reader drive or local folder to send, import, or manage shelves.",
            p,
        ))
        .child(row().child(tonal_button(
            "connect-folder",
            "Connect folder…",
            p,
            !s.busy,
            |_, tx| State::open_mounted(None, tx),
        )));
    let Some(folder) = &d.folder else {
        return card_el;
    };
    let destination = d.model.as_ref().map_or("Folder", |m| m.name.as_str());
    let dest_kind = if d.model.is_some() {
        "reader"
    } else {
        "folder"
    };
    let count = crate::theme::plural(d.books.len(), "book", "books");
    card_el = card_el
        .child(
            row()
                .key("mounted-header-row")
                .w_full()
                .center_y()
                .flex_wrap()
                .gap(8.)
                .child(crate::theme::title_sm(destination, p).min_w(0.).truncate())
                .child(badge(count, BadgeTone::Neutral, p)),
        )
        .child(
            muted(folder.display().to_string(), p)
                .key("mounted-path-label")
                .w_full()
                .truncate()
                .help(folder.display().to_string()),
        );
    if d.model.as_ref().is_some_and(|m| m.profile.kobo()) {
        card_el = card_el.child(
            muted(
                "Kobo readers index newly sent files after safely disconnecting. Reconnect to organize shelves.",
                p,
            )
            .key("mounted-kobo-note"),
        );
    }
    card_el = card_el.child(mounted_device_actions(s, dest_kind, p));
    if d.model.is_some()
        && let Some(edit) = &d.storage_edit
    {
        card_el = card_el.child(storage_rename_row(
            StorageRenameSpec {
                row_key: "mounted-storage-edit-row",
                input_key: "mounted-storage-name",
                cancel_key: "mounted-cancel-name",
                save_key: "mounted-save-name",
                label: "Storage name",
                placeholder: "Storage name…",
                edit,
                busy: s.busy,
                p,
            },
            |s: &mut State| {
                s.devices
                    .storage_edit
                    .as_mut()
                    .unwrap_or(&mut s.scratch_edit)
            },
            |s, _| s.devices.storage_edit = None,
            |s, _| s.rename_mounted(),
        ));
    }
    for child in mounted_send_section(s, dest_kind, p) {
        card_el = card_el.child(child);
    }
    let m_needle = d.mounted_filter.text.trim().to_lowercase();
    let selected = d
        .mounted_selected
        .and_then(|i| d.books.get(i))
        .filter(|b| device_book_matches_filter(b, &m_needle, true));
    if let Some(info) = selected.and_then(|b| b.kobo.as_deref()) {
        for child in mounted_kobo_metadata(info, p) {
            card_el = card_el.child(child);
        }
    }
    for child in mounted_selection_controls(s, folder, selected, dest_kind, p) {
        card_el = card_el.child(child);
    }
    if let Some(controls) = kobo::view(s, selected, p) {
        card_el = card_el.child(controls);
    }
    card_el = card_el.child(folder_driver_settings(s, p));
    for child in mounted_book_list(s, &m_needle, p) {
        card_el = card_el.child(child);
    }
    card_el
}

fn reading_app_presets(s: &State, p: Palette) -> El {
    use bindery_devices::presets::{ReadingApp, Transport, apply};
    let mut panel = crate::theme::inset_panel(p)
        .child(crate::theme::title_sm("Android reading apps", p))
        .child(muted(
            "Choose default book formats for Android devices. Individual device settings take priority.",
            p,
        ));
    for (key, label, transport, current) in [
        (
            "usb",
            "USB storage",
            Transport::Android,
            s.devices.android_usb_app,
        ),
        (
            "mtp",
            "Direct USB (MTP)",
            Transport::Mtp,
            s.devices.android_mtp_app,
        ),
    ] {
        let selected = usize::from(current == ReadingApp::Kindle);
        let control = crate::ui::segmented_control(
            format!("reading-app-{key}"),
            format!("{label} reading app"),
            &["EPUB", "Kindle"],
            selected,
            p,
            !s.busy && s.devices.driver_editor.is_none(),
            move |s, idx, _| {
                let app = if idx == 1 {
                    ReadingApp::Kindle
                } else {
                    ReadingApp::GenericEpub
                };
                let name = if app == ReadingApp::Kindle {
                    "Kindle"
                } else {
                    "EPUB"
                };
                s.run("Saving transfer settings…", move || {
                    apply(transport, app).map_err(|e| e.to_string())?;
                    Ok(Update::ReadingAppSaved(
                        transport,
                        app,
                        format!("{label} now uses the {name} defaults."),
                    ))
                });
            },
        );
        panel = panel.child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .flex_wrap()
                .child(muted(label, p).grow(1.))
                .child(control),
        );
    }
    panel
}

pub(crate) fn format_driver_transport(transport: &str) -> &str {
    match transport {
        "MTP" => "Direct USB (MTP)",
        "USB mass storage" => "USB drive",
        "folder" => "Local folder",
        "wireless" => "Wireless",
        other => other,
    }
}

pub(crate) fn format_driver_name(driver: &Driver) -> String {
    if let Some(gui) = driver
        .profile
        .as_ref()
        .map(|p| p.gui_name.trim())
        .filter(|s| !s.is_empty())
    {
        return gui.to_owned();
    }
    let name = driver.name.trim();
    if name.eq_ignore_ascii_case("SmartDevice App Interface") {
        return "Wireless reading apps".to_owned();
    }
    if name.eq_ignore_ascii_case("Folder Device Interface") {
        return "Connected folder".to_owned();
    }
    if name.eq_ignore_ascii_case("MTP Device Interface") {
        return "MTP e-readers & tablets".to_owned();
    }
    let lower = name.to_ascii_lowercase();
    for suffix in [
        " device interface",
        " app interface",
        " interface",
        " reader driver",
        " driver",
    ] {
        if lower.ends_with(suffix) {
            let trimmed = name[..name.len() - suffix.len()].trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    name.to_owned()
}

fn advanced_device_settings_card(s: &State, p: Palette) -> El {
    let kit = crate::theme::kit_ref(p);
    let d = &s.devices;
    let mut list = col().w_full().pt(8.).gap(4.);
    for (i, driver) in d.drivers.iter().enumerate() {
        list = list.child(
            rune_kit::ListRow::new(format_driver_name(driver))
                .key(format!("driver-row-{i}"))
                .trailing_accessory(badge(
                    format_driver_transport(&driver.transport),
                    BadgeTone::Neutral,
                    p,
                ))
                .build(kit),
        );
    }
    let drivers_section = crate::theme::inset_panel(p).child(
        Collapsible::new(
            format!("Supported e-readers ({})", d.drivers.len()),
            d.inventory_visible,
        )
        .arrow_always()
        .arrow_end()
        .on_toggle(|s: &mut State| s.devices.inventory_visible = !s.devices.inventory_visible)
        .child(list)
        .build(kit)
        .key("driver-inventory"),
    );
    let log_count = bindery_devices::diag::len();
    let log_badge = if log_count == 0 {
        "Empty".to_owned()
    } else {
        crate::theme::plural(log_count, "entry", "entries")
    };
    let debug_log_section = crate::theme::inset_panel(p).child(
        col()
            .w_full()
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(crate::theme::title_sm("Transfer debug log", p))
                    .child(badge(log_badge, BadgeTone::Neutral, p)),
            )
            .child(muted(
                "Records recent USB, MTP, Wireless, and XTEINK transfer events (metadata only). Set BINDERY_DEVICE_LOG=1 or a file path to mirror live logs.",
                p,
            ))
            .child(
                row()
                    .gap(8.)
                    .child(tonal_button(
                        "device-debug-log-copy",
                        "Copy debug log",
                        p,
                        log_count > 0,
                        |s, tx| {
                            let text = bindery_devices::diag::dump();
                            if text.is_empty() {
                                s.set_info("Transfer debug log is empty.");
                            } else {
                                tx.copy(text);
                                s.set_success("Copied device transfer debug log to clipboard.");
                            }
                        },
                    ))
                    .child(button(
                        "device-debug-log-clear",
                        "Clear log",
                        p,
                        log_count > 0,
                        |s, _| {
                            bindery_devices::diag::clear();
                            s.set_info("Cleared transfer debug log.");
                        },
                    )),
            ),
    );
    let body = col()
        .w_full()
        .pt(8.)
        .gap(12.)
        .child(reading_app_presets(s, p))
        .child(drivers_section)
        .child(debug_log_section);
    card(p).child(
        Collapsible::new("Advanced device settings", d.advanced_open)
            .title_with(move |_, _| heading("Advanced device settings", 18., p))
            .arrow_always()
            .arrow_end()
            .on_toggle(|s: &mut State| s.devices.advanced_open = !s.devices.advanced_open)
            .child(body)
            .build(kit)
            .key("advanced-device-settings"),
    )
}

fn handle_devices_key(s: &mut State, k: &rune::KeyEvent, _: &mut Tx) -> bool {
    if s.busy || s.shortcuts_open || s.popup_menu.is_some() || s.devices.conversion.is_some() {
        return false;
    }
    if crate::ui::is_plain_escape(k) {
        if s.devices.dismiss_inline_state() {
            s.focused_inputs.clear();
            return true;
        }
        s.close_devices();
        s.focused_inputs.clear();
        return true;
    }
    false
}

pub(crate) fn view(s: &State, p: Palette, width: f32, overlays: &mut Vec<El>) -> El {
    let kit = crate::theme::kit_ref(p);
    let d = &s.devices;
    if let Some(prompt) = &d.conversion {
        convert::mount_dialog(prompt, s.busy, p, overlays);
    }
    let page_viewport = col()
        .key("devices-page-scroll")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let page = col().w_full().gap(16.).shrink_by(0.).child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(headline("Devices & e-readers", p)),
    );

    let cards = if width < 920. {
        col()
            .key("devices-cards-stacked")
            .w_full()
            .gap(16.)
            .child(wireless_card(s, p))
            .child(folder_card(s, p))
            .child(mtp::view(s, p))
            .child(xteink::view(s, p))
    } else {
        let left_col = col()
            .key("devices-col-left")
            .grow(1.)
            .min_w(0.)
            .gap(16.)
            .child(wireless_card(s, p))
            .child(mtp::view(s, p));

        let right_col = col()
            .key("devices-col-right")
            .grow(1.)
            .min_w(0.)
            .gap(16.)
            .child(folder_card(s, p))
            .child(xteink::view(s, p));

        row()
            .key("devices-cards-columns")
            .w_full()
            .gap(16.)
            .child(left_col)
            .child(right_col)
    };

    page_viewport
        .child(page.child(cards).child(advanced_device_settings_card(s, p)))
        .scroll_bar(kit)
        .key_layer(handle_devices_key)
}

#[cfg(test)]
mod reading_app_and_kobo_tests {
    use super::*;
    use crate::tests::{click, drain_ui_job, run_isolated_config, test_runtime_with};
    use std::fs;

    #[test]
    fn reading_app_segmented_controls_update_only_the_selected_driver() {
        let Some(_) = run_isolated_config(
            "device::reading_app_and_kobo_tests::reading_app_segmented_controls_update_only_the_selected_driver",
            false,
        ) else {
            return;
        };
        let mut state = State::default();
        state.devices.visible = true;
        state.devices.advanced_open = true;
        let mut ui = test_runtime_with(state, (1280., 1600.));
        for (segment, usb, mtp) in [
            ("reading-app-usb/segment1", true, false),
            ("reading-app-mtp/segment1", true, true),
            ("reading-app-usb/segment0", false, true),
            ("reading-app-mtp/segment0", false, false),
        ] {
            click(&mut ui, segment);
            drain_ui_job(&mut ui);
            for (file, expected) in [
                ("device_drivers_ANDROID.py.json", usb),
                ("mtp_devices.json", mtp),
            ] {
                assert_eq!(
                    folder::config_file(file).unwrap()["format_map"][0] == "azw3",
                    expected,
                    "{segment}: {file}"
                );
            }
            assert_eq!(
                ui.state.devices.android_usb_app == bindery_devices::presets::ReadingApp::Kindle,
                usb
            );
            assert_eq!(
                ui.state.devices.android_mtp_app == bindery_devices::presets::ReadingApp::Kindle,
                mtp
            );
        }
    }

    #[test]
    fn unified_transfer_settings_saves_kobo_options_without_clobbering_other_keys() {
        let Some(cfg) = run_isolated_config(
            "device::reading_app_and_kobo_tests::unified_transfer_settings_saves_kobo_options_without_clobbering_other_keys",
            false,
        ) else {
            return;
        };
        let path = cfg.join("device_drivers_KOBOTOUCH.py.json");
        fs::write(
            &path,
            br##"{"save_template":"Books/{title}","modify_css":true,"letterbox_fs_covers_color":"#123abc","read_metadata":false,"use_subdirs":false}"##,
        )
        .unwrap();

        let profile = bindery_devices::drivers()
            .into_iter()
            .filter_map(|d| d.profile)
            .find(|p| p.config == "KOBOTOUCH")
            .unwrap();
        let mut state = State::default();
        state.devices.visible = true;
        state.devices.folder = Some(cfg.join("kobo"));
        state.devices.model = Some(Mounted {
            name: "Kobo Libra 2".into(),
            profile: Box::new(profile),
            storage: folder::Storage::Main,
        });
        let mut ui = test_runtime_with(state, (1280., 1600.));
        click(&mut ui, "driver-settings-open");
        click(&mut ui, "driver-template");
        click(&mut ui, "driver-kobo-kepubify");
        click(&mut ui, "driver-kobo-covers");
        click(&mut ui, "driver-save");
        drain_ui_job(&mut ui);

        assert!(ui.state.devices.driver_editor.is_none());
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["kepubify"], false);
        assert_eq!(saved["upload_covers"], true);
        assert_eq!(saved["save_template"], "Books/{title}");
        assert_eq!(saved["modify_css"], true);
        assert_eq!(saved["letterbox_fs_covers_color"], "#123abc");
        assert_eq!(saved["read_metadata"], false);
        assert_eq!(saved["use_subdirs"], false);

        // Explicitly choosing Author / Title updates save_template and enables use_subdirs.
        click(&mut ui, "driver-settings-open");
        click(&mut ui, "driver-layout/segment0");
        click(&mut ui, "driver-save");
        drain_ui_job(&mut ui);
        let saved2: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved2["save_template"], "{author_sort}/{title} - {authors}");
        assert_eq!(saved2["use_subdirs"], true);
    }

    #[test]
    fn device_debug_log_copy_and_clear_buttons_work_in_advanced_settings() {
        let sentinel = "sentinel=debug-log-ui-test";
        bindery_devices::diag::record("folder", "send_ok", format_args!("{sentinel}"));
        assert!(bindery_devices::diag::dump().contains(sentinel));

        let mut state = State::default();
        state.devices.visible = true;
        state.devices.advanced_open = true;
        let mut ui = test_runtime_with(state, (1280., 1600.));
        ui.frame(1. / 60.);

        click(&mut ui, "device-debug-log-copy");
        assert_eq!(
            ui.state.message,
            "Copied device transfer debug log to clipboard."
        );

        click(&mut ui, "device-debug-log-clear");
        assert_eq!(ui.state.message, "Cleared transfer debug log.");
        assert!(!bindery_devices::diag::dump().contains(sentinel));
    }

    #[test]
    fn kobo_metadata_panel_strips_html_description_and_formats_date_created() {
        let mut state = State::default();
        state.devices.visible = true;
        state.devices.folder = Some(PathBuf::from("/tmp/kobo"));
        state.devices.mounted_selected = Some(0);
        state.devices.books = vec![DeviceBook {
            title: "Dune Messiah".into(),
            authors: vec!["Frank Herbert".into()],
            path: "Herbert/Dune Messiah.kepub.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: Some(Box::new(bindery_devices::kobo_catalogue::KoboBook {
                content_id: "file:///mnt/onboard/Herbert/Dune Messiah.kepub.epub".into(),
                available_file: true,
                sideloaded: true,
                allows_shelves: true,
                metadata: std::collections::BTreeMap::from([
                    (
                        "Description".into(),
                        "<p class=\"description\">A &amp; B<br />C &lt; 10</p>".into(),
                    ),
                    ("DateCreated".into(), "1969-10-15T00:00:00Z".into()),
                ]),
            })),
        }];
        let mut ui = test_runtime_with(state, (1280., 1200.));
        ui.frame(1. / 60.);
        let texts: Vec<String> = ui.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.iter().any(|t| t == "A & B\nC < 10"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "1969-10-15"), "{texts:?}");
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("<p") || t.contains("T00:00:00Z")),
            "{texts:?}"
        );

        // Empty-after-strip HTML description and undefined Calibre sentinel date omit the metadata list.
        let meta = &mut ui.state.devices.books[0].kobo.as_mut().unwrap().metadata;
        meta.insert("Description".into(), "<p></p>".into());
        meta.insert("DateCreated".into(), "0101-01-01T00:00:00Z".into());
        ui.invalidate();
        ui.frame(1. / 60.);
        assert!(ui.find("mounted-kobo-meta").is_none());
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    use crate::{
        Library,
        tests::{drain_job, run_isolated_config},
    };
    use std::{collections::BTreeMap, fs};

    #[test]
    fn wireless_starts_by_default_and_respects_saved_profiles() {
        use bindery_catalogue::preferences;
        use bindery_devices::wireless::preferences::FILE;
        use std::net::{TcpListener, UdpSocket};
        use std::time::Duration;
        use std::{env, process::Command};

        // Must unset BINDERY_CONFIG_DIRECTORY and isolate HOME/APPDATA/XDG_CONFIG_HOME
        // (cannot use run_isolated_config, which sets BINDERY_CONFIG_DIRECTORY and
        // disables the stock Calibre SmartDevice fallback in folder::config_file).
        let child = "BINDERY_WIRELESS_START_TEST";
        if env::var_os(child).is_none() {
            let home = tempfile::tempdir().unwrap();
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "device::transfer_tests::wireless_starts_by_default_and_respects_saved_profiles",
                ])
                .env(child, "1")
                .env_remove("BINDERY_CONFIG_DIRECTORY")
                .env_remove("CALIBRE_CONFIG_DIRECTORY")
                .env("HOME", home.path())
                .env("APPDATA", home.path())
                .env("XDG_CONFIG_HOME", home.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let local = preferences::bindery_config_dir().unwrap();
        let stock = local.with_file_name("calibre");
        fs::create_dir_all(&stock).unwrap();
        fs::create_dir_all(&local).unwrap();
        let fresh = local.join("Fresh");
        bindery_catalogue::create(&fresh).unwrap();
        let mut first = State::default();
        first.set_library(Library::open(&fresh).unwrap());
        first.devices.waker = Some(Arc::new(|| {}));
        first.load_device_settings();
        first.devices.bind = TextEdit::new("127.0.0.1");
        first.init_device_connections();
        assert!(first.devices.wireless_autostart);
        drain_job(&mut first);
        assert!(first.devices.wireless.is_some());
        drop(first);
        assert!(!local.join(FILE).exists());
        for options in [
            serde_json::json!([false]),
            serde_json::json!([true, "", 42]),
            serde_json::json!([true, "", "", "", false, "", false, "", "", "", false, 42]),
        ] {
            fs::write(
                stock.join(FILE),
                serde_json::json!({"extra_customization": options}).to_string(),
            )
            .unwrap();
            let mut disabled = State::default();
            disabled.load_device_settings();
            assert!(!disabled.devices.wireless_autostart);
        }
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let profile = serde_json::json!({"extra_customization":[true,"","test password","",true,port.to_string(),false,"","","",false,"127.0.0.1"]}).to_string();
        fs::write(stock.join(FILE), &profile).unwrap();
        fs::write(local.join("server-config.txt"), "port 8181\n").unwrap();
        let mut s = State::default();
        s.devices.waker = Some(Arc::new(|| {}));
        s.init_device_connections();
        assert!(s.devices.wireless_autostart);
        assert!(!s.busy);
        assert_eq!(s.devices.password.text, "test password");
        for name in ["First", "Second"] {
            let lib = local.join(name);
            bindery_catalogue::create(&lib).unwrap();
            s.set_library(Library::open(&lib).unwrap());
            drain_job(&mut s);
            let service = s.devices.wireless.as_ref().unwrap();
            assert_eq!(service.port, port);
            assert_eq!(service.addresses, [Ipv4Addr::LOCALHOST]);
            let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            client
                .send_to(
                    b"hi there",
                    (Ipv4Addr::LOCALHOST, service.udp_port.unwrap()),
                )
                .unwrap();
            let mut bytes = [0; 512];
            let n = client.recv(&mut bytes).unwrap();
            let response = std::str::from_utf8(&bytes[..n]).unwrap();
            assert!(response.starts_with("calibre wireless device client (on "));
            assert!(response.ends_with(&format!(";8181,{port}")));
            s.library_device_connections();
            assert!(!s.busy);
        }
        assert!(!local.join(FILE).exists());
        s.toggle_wireless_startup();
        drain_job(&mut s);
        assert!(s.devices.wireless.is_some());
        drop(s);
        let mut next = State::default();
        next.set_library(Library::open(&local.join("First")).unwrap());
        next.devices.waker = Some(Arc::new(|| {}));
        next.init_device_connections();
        assert!(!next.devices.wireless_autostart && !next.busy);
        next.toggle_wireless_startup();
        for _ in 0..2 {
            drain_job(&mut next);
        }
        assert_eq!(next.devices.wireless.as_ref().unwrap().port, port);
        assert_eq!(fs::read_to_string(stock.join(FILE)).unwrap(), profile);
    }

    #[test]
    fn legacy_null_wireless_extra_customization_and_fields_preserve_autostart() {
        use bindery_devices::wireless::preferences::FILE;
        let Some(cfg) = run_isolated_config(
            "device::transfer_tests::legacy_null_wireless_extra_customization_and_fields_preserve_autostart",
            false,
        ) else {
            return;
        };
        let path = cfg.join(FILE);

        // 1. extra_customization: null behaves like missing -> autostart enabled with defaults.
        fs::write(&path, r#"{"extra_customization":null}"#).unwrap();
        let mut s = State::default();
        s.load_device_settings();
        assert!(s.devices.wireless_autostart);
        assert_eq!(s.devices.password.text, "");
        assert_eq!(s.devices.bind.text, "0.0.0.0");

        // 2. null password (opts[2]) and null bind address (opts[11]) preserve autostart and default cleanly.
        for (opts, expected_pw, expected_bind) in [
            (
                serde_json::json!([
                    true, false, null, "", false, "9090", false, "", "", "", false, null
                ]),
                "",
                "0.0.0.0",
            ),
            (
                serde_json::json!([
                    true, "", "secret", "", false, "9090", false, "", "", "", false, null
                ]),
                "secret",
                "0.0.0.0",
            ),
            (
                serde_json::json!([
                    true,
                    "",
                    null,
                    "",
                    false,
                    "9090",
                    false,
                    "",
                    "",
                    "",
                    false,
                    "127.0.0.1"
                ]),
                "",
                "127.0.0.1",
            ),
        ] {
            fs::write(
                &path,
                serde_json::json!({"extra_customization": opts}).to_string(),
            )
            .unwrap();
            let mut st = State::default();
            st.load_device_settings();
            assert!(st.devices.wireless_autostart, "opts={opts}");
            assert_eq!(st.devices.password.text, expected_pw, "opts={opts}");
            assert_eq!(st.devices.bind.text, expected_bind, "opts={opts}");
        }

        // 3. Invalid non-string/non-null password or bind values and non-null/non-array extra_customization still fail closed.
        for raw in [
            serde_json::json!({"extra_customization": [true, "", 42]}),
            serde_json::json!({"extra_customization": [true, "", true]}),
            serde_json::json!({"extra_customization": [true, "", []]}),
            serde_json::json!({"extra_customization": [true, "", "", "", false, "", false, "", "", "", false, 42]}),
            serde_json::json!({"extra_customization": [true, "", "", "", false, "", false, "", "", "", false, false]}),
            serde_json::json!({"extra_customization": [true, "", "", "", false, "", false, "", "", "", false, {}]}),
            serde_json::json!({"extra_customization": "invalid"}),
            serde_json::json!({"extra_customization": {}}),
        ] {
            fs::write(&path, raw.to_string()).unwrap();
            let mut st = State::default();
            st.load_device_settings();
            assert!(!st.devices.wireless_autostart, "raw={raw}");
        }
    }

    fn sample_library_book(
        id: i64,
        title: &str,
        authors: &[&str],
        uuid: Option<&str>,
        author_sort: Option<&str>,
    ) -> crate::Book {
        let mut extra = BTreeMap::new();
        if let Some(u) = uuid {
            extra.insert("uuid".into(), vec![u.into()]);
        }
        if let Some(sort) = author_sort {
            extra.insert("author_sort".into(), vec![sort.into()]);
        }
        crate::Book {
            id,
            title: title.into(),
            authors: authors.iter().map(|s| (*s).into()).collect(),
            tags: vec![],
            series: None,
            modified: String::new(),
            formats: vec![],
            directory: PathBuf::from("Author/Book (1)"),
            extra,
        }
    }

    #[test]
    fn book_on_device_matches_uuid_app_id_and_normalized_title_author_sort() {
        let devices = Devices {
            folder: Some(PathBuf::from("/mnt/reader")),
            books: vec![
                DeviceBook {
                    title: "Renamed On Device".into(),
                    authors: vec!["Someone Else".into()],
                    path: "uuid.epub".into(),
                    uuid: Some("11111111-2222-3333-4444-555555555555".into()),
                    application_id: None,
                    kobo: None,
                    collections: vec![],
                },
                DeviceBook {
                    title: "Different Title".into(),
                    authors: vec!["Other Author".into()],
                    path: "appid.epub".into(),
                    uuid: None,
                    application_id: Some(42),
                    kobo: None,
                    collections: vec![],
                },
                DeviceBook {
                    title: "The_Star's: Edge!".into(),
                    authors: vec!["Le Guin, Ursula K.".into()],
                    path: "norm.epub".into(),
                    uuid: None,
                    application_id: None,
                    kobo: None,
                    collections: vec![],
                },
            ],
            ..Default::default()
        };

        // 1) UUID match
        let by_uuid = sample_library_book(
            1,
            "Original Library Title",
            &["Library Author"],
            Some("11111111-2222-3333-4444-555555555555"),
            None,
        );
        assert!(devices.book_on_device(&by_uuid));

        // 2) application_id match
        let by_app_id = sample_library_book(42, "Totally Unrelated", &["Writer"], None, None);
        assert!(devices.book_on_device(&by_app_id));

        // 3) Normalized title + author_sort match
        let by_norm = sample_library_book(
            99,
            "The Star's Edge",
            &["Ursula K. Le Guin"],
            None,
            Some("Le Guin, Ursula K."),
        );
        assert!(devices.book_on_device(&by_norm));

        // Non-matching book
        let unmatched = sample_library_book(100, "No Match Here", &["Nobody"], None, None);
        assert!(!devices.book_on_device(&unmatched));
    }

    #[test]
    fn batch_send_reports_failure_and_continues_with_remaining_books() {
        let mut attempted = Vec::new();
        let targets = [
            (3, "Alpha".to_owned()),
            (4, "Beta".to_owned()),
            (5, "Gamma".to_owned()),
        ];
        let (msg, status) = send_books(&targets, "X4", |id| {
            attempted.push(id);
            if id == 4 {
                Err(std::io::Error::other("collision"))
            } else {
                Ok(())
            }
        });
        assert_eq!(attempted, [3, 4, 5]);
        assert_eq!(status, crate::theme::StatusLevel::Error);
        assert!(
            msg.contains("2 books") && msg.contains("“Beta”: collision"),
            "{msg}"
        );
    }

    #[test]
    fn send_selected_folder_auto_converts_and_sends_all() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        let volume = tmp.path().join("Reader");
        fs::create_dir(&volume).unwrap();
        bindery_catalogue::create(&lib).unwrap();

        let src1 = tmp.path().join("First.txt");
        let src2 = tmp.path().join("Second.txt");
        fs::write(&src1, b"First book body.").unwrap();
        fs::write(&src2, b"Second book body.").unwrap();
        let (id1, _) = bindery_catalogue::import_file(&lib, &src1).unwrap();
        let (id2, _) = bindery_catalogue::import_file(&lib, &src2).unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.selected_books.insert(id1);
        s.selected_books.insert(id2);
        s.devices.auto_convert = true;
        let mut profile = folder::Profile::folder();
        profile.config = "BATCH_SEND_TEST".into();
        profile.formats = vec!["epub".into()];
        s.devices.model = Some(Mounted {
            name: "Batch Reader".into(),
            profile: Box::new(profile),
            storage: folder::Storage::Main,
        });
        s.devices.folder = Some(volume);

        let ids = s.selected_book_ids();
        s.send_folder_books(&ids, false);
        drain_job(&mut s);
        drain_job(&mut s);
        assert_eq!(
            s.message_level,
            crate::theme::StatusLevel::Success,
            "{}",
            s.message
        );
        assert_eq!(s.devices.books.len(), 2, "{}", s.message);
        assert!(s.devices.books.iter().all(|b| b.path.ends_with(".epub")));
    }

    #[test]
    fn mounted_card_name_survives_reconnect_without_changing_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let model = Mounted {
            name: "Default".into(),
            profile: Box::new(folder::Profile::folder()),
            storage: folder::Storage::CardA,
        };
        let path = root.join(model.profile.drive_info_names().0);
        fs::write(
            &path,
            r#"{"device_store_uuid":"abc","device_name":"Original","vendor":17}"#,
        )
        .unwrap();
        let mut s = State::default();
        s.read_mounted(root.into(), Some(model.clone()));
        drain_job(&mut s);
        assert_eq!(s.devices.model.as_ref().unwrap().name, "Original");
        s.devices.storage_edit = Some(TextEdit::new("My card"));
        s.rename_mounted();
        drain_job(&mut s);
        assert!(s.devices.storage_edit.is_none());
        s.devices.disconnect_folder();
        s.read_mounted(root.into(), Some(model));
        drain_job(&mut s);
        assert_eq!(s.devices.model.as_ref().unwrap().name, "My card");
        let info: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(info["location_code"], "A");
        assert_eq!(info["device_store_uuid"], "abc");
        assert_eq!(info["vendor"], 17);
    }

    #[test]
    fn update_mounted_metadata_and_disconnect_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        let volume = tmp.path().join("Reader");
        fs::create_dir(&volume).unwrap();
        bindery_catalogue::create(&lib).unwrap();

        let src = tmp.path().join("Meadow.txt");
        fs::write(&src, b"Meadow text.").unwrap();
        let (id, _) = bindery_catalogue::import_file(&lib, &src).unwrap();
        folder::send_to_folder(&volume, &lib, id).unwrap();

        let changes = BTreeMap::from([("title".to_owned(), "Meadow Revised".to_owned())]);
        bindery_catalogue::edit(&lib, id, &changes, None).unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.devices.folder = Some(volume.clone());
        s.devices.books = folder::folder_books(&volume).unwrap();

        s.update_mounted_metadata();
        drain_job(&mut s);
        assert_eq!(s.devices.books.len(), 1);
        assert_eq!(s.devices.books[0].title, "Meadow Revised");

        s.devices.disconnect_folder();
        assert!(s.devices.folder.is_none());
        assert!(s.devices.model.is_none());
        assert!(s.devices.books.is_empty());
    }

    #[test]
    fn wireless_fixed_port_zero_blank_and_reload_never_leave_port_empty() {
        use bindery_devices::wireless::preferences::FILE;
        let Some(cfg) = run_isolated_config(
            "device::transfer_tests::wireless_fixed_port_zero_blank_and_reload_never_leave_port_empty",
            false,
        ) else {
            return;
        };
        let write_profile = |use_fixed: bool, port: serde_json::Value| {
            let profile = serde_json::json!({
                "extra_customization": [true, "", "", "", use_fixed, port, false, "", "", "", false, "127.0.0.1"]
            });
            fs::write(cfg.join(FILE), profile.to_string()).unwrap();
        };

        let mut s = State::default();
        // 1. Fixed port enabled with a real port number
        write_profile(true, serde_json::json!("9090"));
        s.load_device_settings();
        assert_eq!(s.devices.port.text(), "9090");
        assert_eq!(s.wireless_settings().unwrap().1, 9090);

        // 2. Reload after fixed port set to "0", 0, or blank — must never leave NumberField empty
        for port_val in [
            serde_json::json!("0"),
            serde_json::json!(0),
            serde_json::json!(""),
        ] {
            write_profile(true, port_val);
            s.devices.invalidate_settings_if_idle();
            s.load_device_settings();
            assert_eq!(s.devices.port.text(), "0");
            assert_eq!(s.wireless_settings().unwrap().1, 0);
        }

        // 3. Reload after switching back to non-zero, then turning use_fixed_port off
        write_profile(true, serde_json::json!(8081));
        s.devices.invalidate_settings_if_idle();
        s.load_device_settings();
        assert_eq!(s.devices.port.text(), "8081");

        write_profile(false, serde_json::json!(8081));
        s.devices.invalidate_settings_if_idle();
        s.load_device_settings();
        assert_eq!(s.devices.port.text(), "0");
        assert_eq!(s.wireless_settings().unwrap().1, 0);

        // 4. Reload after switching to empty bind/short array/missing config must reset stale values
        fs::write(
            cfg.join(FILE),
            serde_json::json!({
                "extra_customization": [
                    true, "", "secret", "", false, 0, false, "", "", "", false, "127.0.0.1",
                    false, false, false, false, false, true
                ]
            })
            .to_string(),
        )
        .unwrap();
        s.devices.invalidate_settings_if_idle();
        s.load_device_settings();
        assert_eq!(s.devices.bind.text, "127.0.0.1");
        assert_eq!(s.devices.password.text, "secret");
        assert!(s.devices.wireless_autostart);

        fs::write(
            cfg.join(FILE),
            serde_json::json!({
                "extra_customization": [false, ""]
            })
            .to_string(),
        )
        .unwrap();
        s.devices.invalidate_settings_if_idle();
        s.load_device_settings();
        assert_eq!(s.devices.bind.text, "0.0.0.0");
        assert_eq!(s.devices.password.text, "");
        assert!(!s.devices.wireless_autostart);
    }

    #[test]
    fn safe_remote_filename_blocks_traversal_and_falls_back() {
        assert_eq!(safe_remote_filename("/books/Novel.epub"), "Novel.epub");
        assert_eq!(safe_remote_filename(r"\..\..\evil.epub"), "evil.epub");
        assert_eq!(
            safe_remote_filename(r"C:\Users\victim\evil.epub"),
            "evil.epub"
        );
        assert_eq!(safe_remote_filename("C:evil.epub"), "evil.epub");
        for bad in ["", "/", "/books/", "/..", "..", ".", "C:", r"C:\"] {
            assert_eq!(safe_remote_filename(bad), "book.epub", "input={bad:?}");
        }
    }

    #[test]
    fn wireless_sync_defers_refresh_while_clean_metadata_editor_is_open() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        bindery_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("Quiet.txt");
        fs::write(&src, b"Quiet text.").unwrap();
        bindery_catalogue::import_file(&lib, &src).unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.edit();
        let editor = s.editor.as_ref().expect("metadata editor should be open");
        assert!(!editor.is_dirty(), "editor starts clean");

        s.handle_wireless_event(Event::Synchronized {
            changed: true,
            marks: None,
            future: Vec::new(),
            transfer_error: None,
        });
        assert!(
            s.pending_refresh,
            "wireless sync must defer refresh while clean metadata editor is open"
        );
        assert!(
            !s.busy,
            "wireless sync must not start background refresh while editor is open"
        );
        assert!(
            s.editor.is_some(),
            "clean open metadata editor must remain open"
        );
        assert!(
            !s.flush_pending_refresh(),
            "flush_pending_refresh must remain deferred while editor is open"
        );
        assert!(s.pending_refresh);

        // Once the editor closes, the deferred refresh flushes.
        s.editor = None;
        assert!(s.flush_pending_refresh());
        assert!(!s.pending_refresh);
        assert!(s.busy);
        drain_job(&mut s);
    }

    #[test]
    fn wireless_disconnect_clears_marks_and_disconnect_folder_clears_kobo_shelf() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        bindery_catalogue::create(&lib).unwrap();
        let dev = tmp.path().join("Kobo");
        fs::create_dir_all(&dev).unwrap();

        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());

        // 1. disconnect_folder clears kobo_shelf input.
        s.devices.set_mounted_folder(dev, vec![], None);
        s.devices.kobo_shelf = TextEdit::new("  Reading List  ");
        s.devices.disconnect_folder();
        assert!(s.devices.kobo_shelf.text.is_empty());

        // 2. handle_wireless_event(Connected) & Disconnected clear sync_marks (and accepted on Disconnected).
        s.devices.sync_marks.insert(42);
        s.handle_wireless_event(Event::Connected {
            name: "Reader".into(),
            formats: vec!["epub".into()],
            books: vec![],
        });
        assert!(s.devices.sync_marks.is_empty());

        s.devices.sync_marks.insert(99);
        s.devices.accepted = vec!["epub".into()];
        s.handle_wireless_event(Event::Disconnected("closed".into()));
        assert!(s.devices.sync_marks.is_empty());
        assert!(s.devices.accepted.is_empty());

        // 3. dismiss_inline_state ignores hidden wireless confirmation when wireless card is hidden.
        s.devices.confirm_delete = true;
        s.devices.remote.push(DeviceBook {
            title: "Book".into(),
            authors: vec!["Author".into()],
            path: "book.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        });
        // No wireless reader or listener active -> wireless card is hidden, so dismiss clears the
        // stale flag without swallowing Escape (returns false).
        assert!(!s.devices.dismiss_inline_state());
        assert!(!s.devices.confirm_delete);

        // 4. Filter-hidden wireless & mounted confirmations must not swallow Escape.
        s.devices.bind = TextEdit::new("127.0.0.1");
        s.devices.port.set_value(Some(0.0));
        s.start_wireless(true).unwrap();
        drain_job(&mut s);
        s.devices.reader = Some("KOReader".into());
        s.devices.selected = Some(0);
        s.devices.wireless_filter = TextEdit::new("nonexistent");
        s.devices.confirm_delete = true;
        assert!(
            !s.devices.dismiss_inline_state(),
            "wireless confirmation hidden by wireless_filter must not swallow Escape"
        );
        assert!(!s.devices.confirm_delete);
        s.devices.disconnect();

        let dev2 = tmp.path().join("ReaderFilter");
        fs::create_dir_all(&dev2).unwrap();
        s.devices.set_mounted_folder(
            dev2.clone(),
            vec![DeviceBook {
                title: "Visible Book".into(),
                authors: vec!["Author".into()],
                path: "visible.epub".into(),
                uuid: None,
                application_id: None,
                collections: vec![],
                kobo: None,
            }],
            None,
        );
        s.devices.mounted_selected = Some(0);
        s.devices.mounted_filter = TextEdit::new("other");
        s.devices.confirm_mounted = Some(dev2.join("visible.epub"));
        assert!(
            !s.devices.dismiss_inline_state(),
            "mounted confirmation hidden by mounted_filter must not swallow Escape"
        );

        // 5. Partial-conversion warning helper combines warning and send status cleanly.
        assert_eq!(
            convert::prepend_warning("1 book could not be converted.", "Sent 1 book."),
            "1 book could not be converted. Sent 1 book."
        );

        // 6. Wireless storage notice omits "of 0 B" when TOTAL_SPACE is unavailable (total == 0).
        assert_eq!(
            format_wireless_storage_notice(0, 512 * 1024 * 1024),
            "512.0 MB free on the reader."
        );
        assert_eq!(
            format_wireless_storage_notice(1024 * 1024 * 1024, 512 * 1024 * 1024),
            "512.0 MB free of 1.00 GB on the reader."
        );
    }
}
