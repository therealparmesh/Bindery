#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#![forbid(unsafe_code)]
mod actions;
mod annotations;
mod attachments;
mod bulk_edit;
mod catalogue;
mod cover;
mod device;
mod duplicates;
mod full_text;
mod menu;
mod metadata;
mod prefs_ui;
#[cfg(test)]
mod tests;
mod theme;
mod tools;
mod ui;

use actions::Result;
use bindery_catalogue::library::{Book, Library};
use catalogue::Sort;
use menu::native_menu_items;
#[cfg(test)]
use menu::trigger_native_menu;
use rune::{AppSpec, FileDialogOptions, Latest, TextEdit, Tx};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const PAGE_SIZE: usize = 40;
pub(crate) const APP_NAME: &str = "Bindery";
const APP_ID: &str = "io.github.therealparmesh.bindery";
pub(crate) const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon-runtime.png");
enum Update {
    FullText(bindery_catalogue::full_text::Results),
    ReaderAnnotations(
        Library,
        Vec<bindery_catalogue::annotations::Annotation>,
        String,
        theme::StatusLevel,
    ),
    Annotations(
        PathBuf,
        Vec<bindery_catalogue::annotations::Annotation>,
        Option<(String, theme::StatusLevel)>,
        bool,
    ),
    Attachments(
        PathBuf,
        i64,
        Vec<bindery_catalogue::data_files::Entry>,
        Option<String>,
    ),
    Duplicates(Library, duplicates::Batch),
    Repair(PathBuf, Result<Vec<bindery_repair::Preview>>),
    RepairSettingsLoaded(bool, bindery_repair::decision::ModelStatus),
    RepairKeySaved(bool),
    RepairModelDownloaded(PathBuf, Result<()>, bindery_repair::decision::ModelStatus),
    RepairModelRemoved(PathBuf, Result<()>, bindery_repair::decision::ModelStatus),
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
    StorageRenamed(PathBuf, String),
    FolderEjected(String),
    Catalogue(Library, String, theme::StatusLevel),
    CreatedEmptyBook(Library, i64),
    LibraryCheck(bindery_catalogue::check::Report),
    DeviceSendPrompt(Box<device::convert::Prompt>),
    DeviceConverted(Library, device::convert::AfterConversion, Option<String>),
    AddingPrefsSaved(bool),
    ConversionPrefsSaved(String, bool, bool),
    MetadataPrefsSaved(bool),
    ExportPrefsSaved(String, bool, bool),
    CalibreMigrated(bindery_catalogue::preferences::MigrationReport),
    DriverPrefsSaved,
    ReadingAppSaved(
        bindery_devices::presets::Transport,
        bindery_devices::presets::ReadingApp,
        String,
    ),
    WirelessStarted(Box<bindery_devices::wireless::Wireless>),
    WirelessAutostart(bool),
    WirelessRenamed(u64, String),
    ReplaceDuplicateFormats(bool),
    BulkSrPreview(
        Vec<(i64, String, String)>,
        Vec<(i64, String, String, String)>,
    ),
    BulkSrQueriesSaved(
        Vec<bindery_catalogue::bulk::SavedSearchReplace>,
        Option<String>,
        String,
    ),
    XteinkMatch(Option<i64>),
    Notice(String, theme::StatusLevel),
    Lookup(i64, metadata::LookupQuery, metadata::Downloaded),
    ExtractedMetadata(i64, String, Box<bindery_formats::BookMetadata>),
    CoverDraftReady(i64, PathBuf, String),
    CoverClipboardReady(rune::ClipboardImage),
    AuthorSortComputed(i64, String),
    CategoryLinkLoaded(PathBuf, String, String, Option<String>),
    CategoryNoteLoaded(
        PathBuf,
        String,
        String,
        Option<bindery_catalogue::notes::CategoryNote>,
    ),
    CategoryMetaSaved(PathBuf, Option<Library>, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CategoryMetaKind {
    Link,
    Note,
}

pub(crate) struct CategoryMetaDialog {
    pub(crate) kind: CategoryMetaKind,
    pub(crate) field: String,
    pub(crate) field_label: String,
    pub(crate) value: String,
    pub(crate) input: TextEdit,
    pub(crate) original: String,
    pub(crate) loaded: bool,
    pub(crate) error: Option<String>,
}

struct PageScanLoaded {
    root: PathBuf,
    pages: BTreeMap<i64, Vec<String>>,
}

pub(crate) fn book_error_label(id: i64, title: &str) -> String {
    if title.trim().is_empty() {
        format!("Book {id}")
    } else {
        format!("“{title}”")
    }
}

struct TrashLoaded {
    root: PathBuf,
    formats: Vec<(i64, String)>,
    ids: Vec<i64>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BulkPanel {
    Merge,
    Convert,
    Remove,
}

#[derive(Clone, Debug, PartialEq)]
struct UiState {
    theme_override: Option<bool>,
    cover_grid: bool,
    details_visible: bool,
    tag_browser_open: bool,
    tag_browser_sort_count: bool,
    tag_browser_match_any: bool,
    sort_order: String,
    sort_desc: bool,
    list_columns: BTreeSet<String>,
    tag_split: f32,
    details_split: f32,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            theme_override: None,
            cover_grid: false,
            details_visible: true,
            tag_browser_open: false,
            tag_browser_sort_count: false,
            tag_browser_match_any: false,
            sort_order: Sort::Title.names().0.to_owned(),
            sort_desc: false,
            list_columns: ["series", "rating", "format"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            tag_split: 0.21,
            details_split: 0.68,
        }
    }
}

impl UiState {
    fn from_prefs(prefs: &rune::prefs::Prefs) -> Self {
        let mut st = Self::default();
        macro_rules! load {
            ($($field:ident),+ $(,)?) => {
                $(if let Some(v) = prefs.get(stringify!($field)) {
                    st.$field = v;
                })+
            };
        }
        load!(
            theme_override,
            cover_grid,
            details_visible,
            tag_browser_open,
            tag_browser_sort_count,
            tag_browser_match_any,
            sort_order,
            sort_desc,
            tag_split,
            details_split,
        );
        if let Some(v) = prefs.get::<Vec<String>>("list_columns") {
            st.list_columns = v.into_iter().collect();
        }
        st
    }

    fn save_to_prefs(&self, prev: Option<&Self>, prefs: &mut rune::prefs::Prefs) {
        macro_rules! save {
            ($($field:ident),+ $(,)?) => {
                $(if prev.is_none_or(|p| p.$field != self.$field) {
                    let _ = prefs.set(stringify!($field), &self.$field);
                })+
            };
        }
        save!(
            theme_override,
            cover_grid,
            details_visible,
            tag_browser_open,
            tag_browser_sort_count,
            tag_browser_match_any,
            sort_order,
            sort_desc,
            tag_split,
            details_split,
        );
        if prev.is_none_or(|p| p.list_columns != self.list_columns) {
            let cols: Vec<String> = self.list_columns.iter().cloned().collect();
            let _ = prefs.set("list_columns", &cols);
        }
    }
}

struct State {
    full_text: Option<full_text::Pane>,
    annotations: Option<annotations::Pane>,
    attachments: Option<attachments::Pane>,
    format_change: Option<attachments::FormatChange>,
    duplicate_review: Option<duplicates::Batch>,
    tools_visible: bool,
    tools: tools::Tools,
    devices: device::Devices,
    images: Option<rune::ImageCache>,
    cover: Option<rune::Image>,
    cover_bytes: Option<std::sync::Arc<[u8]>>,
    cover_full: Option<rune::Image>,
    cover_natural_size: [f32; 2],
    library: Option<Library>,
    selected: Option<i64>,
    selected_books: BTreeSet<i64>,
    selected_book_order: Vec<i64>,
    last_checked: Option<i64>,
    confirming_removal: bool,
    bulk_panel: Option<BulkPanel>,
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
    ui_prefs: Option<rune::prefs::Prefs>,
    last_saved_ui_state: Option<UiState>,
    popup_menu: Option<rune::PopupMenuRequest>,
    pending_popup_dismiss: bool,
    format: usize,
    conversion_visible: bool,
    scratch_edit: TextEdit,
    scratch_date: rune_kit::DateFieldState,
    scratch_number: rune_kit::NumberFieldState,
    scratch_combo: rune_kit::ComboboxState,
    scratch_select: rune_kit::SelectState,
    scratch_copy: rune_kit::CopyButtonState,
    query: TextEdit,
    order: Sort,
    sort_desc: bool,
    sort_select: rune_kit::SelectState,
    book_table: rune_kit::TableState,
    convert_target_combo: rune_kit::ComboboxState,
    bulk_convert_combo: rune_kit::ComboboxState,
    tag_browser_open: bool,
    tag_browser_filter: TextEdit,
    tag_browser_sort_count: bool,
    tag_browser_match_any: bool,
    tag_browser_partition: catalogue::TagBrowserPartitionConfig,
    tag_browser_expanded_partitions: BTreeSet<(String, String)>,
    tag_filters: BTreeMap<(String, String), bool>,
    tag_browser_expanded: BTreeSet<String>,
    tag_browser_collapsed_nodes: BTreeSet<(String, String)>,
    category_meta_dialog: Option<CategoryMetaDialog>,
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
    all_extra_categories: catalogue::ExtraCategories,
    scoped_extra_categories: Option<(String, catalogue::ExtraCategories)>,
    on_device_book_ids: BTreeSet<i64>,
    pending_edit_book: Option<i64>,
    saving_editor: bool,
    saving_category_meta: bool,
    pending_view_book: Option<i64>,
    pending_refresh: bool,
    pending_external_files: Vec<PathBuf>,
    pending_external_needs_prompt: bool,
    pending_calibre_urls: Vec<String>,
    pending_calibre_needs_prompt: bool,
    pending_calibre_action: Option<CalibreUrlAction>,
    recent_libraries: Vec<PathBuf>,
    editor: Option<metadata::Editor>,
    page: usize,
    matches: Vec<usize>,
    job: Latest<Result<Update>>,
    cover_loader: Latest<DetailCoverLoaded>,
    grid_cover_loader: Latest<GridCoversLoaded>,
    repair_cover_loader: Latest<RepairCoverLoaded>,
    trash_loader: Latest<Result<TrashLoaded>>,
    prefs_loader: Latest<Box<prefs_ui::LoadedPrefs>>,
    page_scan_enabled: bool,
    page_scan_loader: Latest<PageScanLoaded>,
    pending_page_scan: Option<PageScanLoaded>,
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
            tools_visible: false,
            tools: Default::default(),
            devices: Default::default(),
            images: None,
            cover: None,
            cover_bytes: None,
            cover_full: None,
            cover_natural_size: [380.0, 560.0],
            library: None,
            selected: None,
            selected_books: BTreeSet::new(),
            selected_book_order: Vec::new(),
            last_checked: None,
            confirming_removal: false,
            bulk_panel: None,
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
            ui_prefs: None,
            last_saved_ui_state: None,
            popup_menu: None,
            pending_popup_dismiss: false,
            format: 0,
            conversion_visible: false,
            scratch_edit: TextEdit::new(""),
            scratch_date: rune_kit::DateFieldState::empty(),
            scratch_number: rune_kit::NumberFieldState::empty(),
            scratch_combo: rune_kit::ComboboxState::default(),
            scratch_select: rune_kit::SelectState::new(),
            scratch_copy: rune_kit::CopyButtonState::new(),
            query: TextEdit::new(""),
            order: Sort::Title,
            sort_desc: false,
            sort_select: rune_kit::SelectState::new(),
            book_table: {
                let mut t = rune_kit::TableState::new().key("book-table");
                t.set_sort("title", rune_kit::SortDir::Ascending);
                for col in ["pubdate", "date", "publisher", "tags", "pages", "size"] {
                    t.set_column_hidden(col, true);
                }
                t
            },
            convert_target_combo: rune_kit::ComboboxState::default(),
            bulk_convert_combo: rune_kit::ComboboxState::default(),
            tag_browser_open: false,
            tag_browser_filter: TextEdit::new(""),
            tag_browser_sort_count: false,
            tag_browser_match_any: false,
            tag_browser_partition: catalogue::TagBrowserPartitionConfig::default(),
            tag_browser_expanded_partitions: BTreeSet::new(),
            tag_filters: BTreeMap::new(),
            tag_browser_expanded: ["authors", "series", "tags", "publisher", "formats"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            tag_browser_collapsed_nodes: BTreeSet::new(),
            category_meta_dialog: None,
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
            all_extra_categories: Default::default(),
            scoped_extra_categories: None,
            on_device_book_ids: BTreeSet::new(),
            pending_edit_book: None,
            saving_editor: false,
            saving_category_meta: false,
            pending_view_book: None,
            pending_refresh: false,
            pending_external_files: Vec::new(),
            pending_external_needs_prompt: false,
            pending_calibre_urls: Vec::new(),
            pending_calibre_needs_prompt: false,
            pending_calibre_action: None,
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
            page_scan_enabled: false,
            page_scan_loader: Latest::default(),
            pending_page_scan: None,
            busy: false,
            message: String::new(),
            message_level: theme::StatusLevel::Info,
        }
    }
}

fn strip_os_prefix(arg: &std::ffi::OsStr, prefix: &str) -> Option<std::ffi::OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        arg.as_bytes()
            .strip_prefix(prefix.as_bytes())
            .map(|rest| std::ffi::OsStr::from_bytes(rest).to_os_string())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units: Vec<u16> = arg.encode_wide().collect();
        let pref: Vec<u16> = prefix.encode_utf16().collect();
        units
            .strip_prefix(pref.as_slice())
            .map(std::ffi::OsString::from_wide)
    }
    #[cfg(not(any(unix, windows)))]
    {
        arg.to_str()
            .and_then(|s| s.strip_prefix(prefix))
            .map(std::ffi::OsString::from)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CalibreNoteItem {
    Value(String),
    Id(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CalibreUrlAction {
    SwitchLibrary {
        library: String,
    },
    SwitchLibraryByPath {
        path: PathBuf,
    },
    ShowBook {
        library: Option<String>,
        book_ids: Vec<i64>,
        virtual_library: Option<String>,
    },
    BookDetails {
        library: Option<String>,
        book_id: i64,
    },
    ViewBook {
        library: Option<String>,
        book_id: i64,
        format: Option<String>,
    },
    ShowNote {
        library: Option<String>,
        category: String,
        item: CalibreNoteItem,
    },
    Search {
        library: Option<String>,
        query: String,
        virtual_library: Option<String>,
    },
}

impl CalibreUrlAction {
    fn take_library(&mut self) -> Option<String> {
        match self {
            Self::SwitchLibrary { .. } | Self::SwitchLibraryByPath { .. } => None,
            Self::ShowBook { library, .. }
            | Self::BookDetails { library, .. }
            | Self::ViewBook { library, .. }
            | Self::ShowNote { library, .. }
            | Self::Search { library, .. } => library.take(),
        }
    }
}

fn is_calibre_url(raw: &str) -> bool {
    raw.get(..10)
        .is_some_and(|s| s.eq_ignore_ascii_case("calibre://"))
}

fn is_file_uri(raw: &str) -> bool {
    raw.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
}

pub(crate) fn decode_file_uri(raw: &str) -> Option<PathBuf> {
    if !is_file_uri(raw) {
        return None;
    }
    let location = raw[7..].split(['?', '#']).next()?;
    let (host, _) = location.split_once('/')?;
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let out = percent_decode_bytes(&location[host.len()..], false);
    if out.contains(&0) {
        return None;
    }
    #[cfg(windows)]
    {
        let decoded = String::from_utf8(out).ok()?;
        let trimmed = if decoded.len() >= 3
            && decoded.starts_with('/')
            && decoded.as_bytes()[1].is_ascii_alphabetic()
            && decoded.as_bytes()[2] == b':'
            && (decoded.len() == 3
                || decoded.as_bytes()[3] == b'/'
                || decoded.as_bytes()[3] == b'\\')
        {
            &decoded[1..]
        } else {
            decoded.as_str()
        };
        if trimmed.starts_with("//") || trimmed.starts_with("\\\\") {
            return None;
        }
        Some(PathBuf::from(trimmed))
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::from_utf8(out).ok().map(PathBuf::from)
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_bytes(raw: &str, plus_as_space: bool) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn percent_decode(raw: &str, plus_as_space: bool) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(raw, plus_as_space)).into_owned()
}

fn hex_decode_utf8(hex: &str) -> Option<String> {
    let bytes = hex.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (pairs, _) = bytes.as_chunks::<2>();
    for &[hi_b, lo_b] in pairs {
        let hi = hex_nibble(hi_b)?;
        let lo = hex_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    String::from_utf8(out).ok()
}

fn decode_calibre_hex_prefixed(raw: &str) -> Option<String> {
    if let Some(hex) = raw.strip_prefix("_hex_-")
        && let Some(val) = hex_decode_utf8(hex)
    {
        return Some(val);
    }
    if let Some(hex) = raw.strip_prefix("_hex_")
        && let Some(val) = hex_decode_utf8(hex)
    {
        return Some(val);
    }
    None
}

fn decode_calibre_segment(raw: &str) -> String {
    let decoded = percent_decode(raw, false);
    decode_calibre_hex_prefixed(&decoded).unwrap_or(decoded)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResolvedVirtualLibrary {
    Clear,
    Preserve,
    Select(String),
}

fn parse_virtual_library_param(
    params: &[(String, String)],
    action: &str,
) -> std::result::Result<Option<String>, String> {
    let mut encoded: Option<String> = None;
    let mut plain: Option<String> = None;
    for (k, v) in params {
        match k.to_ascii_lowercase().as_str() {
            "encoded_virtual_library" | "evl" => {
                if v.is_empty() {
                    encoded = Some(String::new());
                } else if let Some(decoded) = hex_decode_utf8(v) {
                    encoded = Some(decoded);
                } else {
                    return Err(format!(
                        "Invalid hex-encoded virtual library in calibre://{action} URL."
                    ));
                }
            }
            "virtual_library" | "vl" if plain.is_none() => {
                plain = Some(v.clone());
            }
            _ => {}
        }
    }
    Ok(encoded.or(plain))
}

fn resolve_calibre_virtual_library(
    lib: &Library,
    requested: Option<&str>,
    preserve_when_absent: bool,
) -> std::result::Result<ResolvedVirtualLibrary, String> {
    match requested.map(str::trim) {
        None => Ok(if preserve_when_absent {
            ResolvedVirtualLibrary::Preserve
        } else {
            ResolvedVirtualLibrary::Clear
        }),
        Some("") | Some("-") => Ok(ResolvedVirtualLibrary::Clear),
        Some("_") => Ok(ResolvedVirtualLibrary::Preserve),
        Some(vl) => {
            let lower = vl.to_lowercase();
            lib.virtual_libraries
                .keys()
                .find(|k| k.to_lowercase() == lower)
                .cloned()
                .map(ResolvedVirtualLibrary::Select)
                .ok_or_else(|| format!("Virtual library “{vl}” was not found in this library."))
        }
    }
}

fn normalize_calibre_lib_id(raw: &str) -> Option<String> {
    let decoded = decode_calibre_segment(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed == "_" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn parse_query_params(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (percent_decode(k, true), percent_decode(v, true)),
            None => (percent_decode(part, true), String::new()),
        })
        .collect()
}

fn parse_book_id_list(segments: &[&str]) -> std::result::Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    for seg in segments {
        let decoded = percent_decode(seg, false);
        for token in decoded.split(',') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            let id = trimmed
                .parse::<i64>()
                .map_err(|_| format!("Invalid book id “{trimmed}” in calibre:// URL."))?;
            if id <= 0 {
                return Err(format!("Invalid book id “{trimmed}” in calibre:// URL."));
            }
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Err("Missing book id in calibre:// URL.".into());
    }
    Ok(ids)
}

pub(crate) fn parse_calibre_url(raw: &str) -> std::result::Result<CalibreUrlAction, String> {
    let trimmed = raw.trim();
    if !is_calibre_url(trimmed) {
        return Err(format!("Not a calibre:// URL: {trimmed}"));
    }
    let after_scheme = &trimmed[10..];
    let without_frag = after_scheme
        .split_once('#')
        .map_or(after_scheme, |(head, _)| head);
    let (path_part, query_part) = without_frag
        .split_once('?')
        .map_or((without_frag, ""), |(p, q)| (p, q));
    let (action_raw, rest_raw) = path_part
        .split_once('/')
        .map_or((path_part, ""), |(a, r)| (a, r));
    let action = action_raw.trim().to_ascii_lowercase();
    let params = parse_query_params(query_part);

    match action.as_str() {
        "switch-library" => {
            let lib_seg = rest_raw
                .split('/')
                .find(|s| !s.is_empty())
                .map(decode_calibre_segment)
                .unwrap_or_default();
            if lib_seg.trim().is_empty() {
                return Err("Missing library name in calibre://switch-library URL.".into());
            }
            Ok(CalibreUrlAction::SwitchLibrary {
                library: lib_seg.trim().to_owned(),
            })
        }
        "switch-library-by-path" => {
            let raw_path = if !rest_raw.is_empty() {
                decode_calibre_segment(rest_raw)
            } else {
                params
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("path"))
                    .map(|(_, v)| decode_calibre_hex_prefixed(v).unwrap_or_else(|| v.clone()))
                    .unwrap_or_default()
            };
            let cleaned = raw_path.trim();
            if cleaned.is_empty() {
                return Err("Missing path in calibre://switch-library-by-path URL.".into());
            }
            let mut path = PathBuf::from(cleaned);
            if cfg!(unix) && !path.is_absolute() && !path.join("metadata.db").is_file() {
                let rooted = PathBuf::from(format!("/{cleaned}"));
                if rooted.exists() {
                    path = rooted;
                }
            }
            Ok(CalibreUrlAction::SwitchLibraryByPath { path })
        }
        "show-book" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://show-book URL.".into());
            }
            let (library, id_segments) = if segments.len() == 1 {
                (None, &segments[..])
            } else {
                (normalize_calibre_lib_id(segments[0]), &segments[1..])
            };
            let book_ids = parse_book_id_list(id_segments)?;
            let virtual_library = parse_virtual_library_param(&params, "show-book")?;
            Ok(CalibreUrlAction::ShowBook {
                library,
                book_ids,
                virtual_library,
            })
        }
        "book-details" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://book-details URL.".into());
            }
            let (library, id_segments) = if segments.len() == 1 {
                (None, &segments[..])
            } else {
                (normalize_calibre_lib_id(segments[0]), &segments[1..])
            };
            let book_ids = parse_book_id_list(id_segments)?;
            Ok(CalibreUrlAction::BookDetails {
                library,
                book_id: book_ids[0],
            })
        }
        "view-book" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return Err("Missing book id in calibre://view-book URL.".into());
            }
            let (library, id_seg, format) = match segments.as_slice() {
                [id] => (None, *id, None),
                [first, second]
                    if first.parse::<i64>().is_ok() && second.parse::<i64>().is_err() =>
                {
                    let fmt = decode_calibre_segment(second);
                    let fmt = (!fmt.trim().is_empty()).then(|| fmt.trim().to_owned());
                    (None, *first, fmt)
                }
                [lib, id] => (normalize_calibre_lib_id(lib), *id, None),
                [lib, id, fmt, ..] => {
                    let fmt = decode_calibre_segment(fmt);
                    let fmt = (!fmt.trim().is_empty()).then(|| fmt.trim().to_owned());
                    (normalize_calibre_lib_id(lib), *id, fmt)
                }
                _ => unreachable!(),
            };
            let book_ids = parse_book_id_list(&[id_seg])?;
            Ok(CalibreUrlAction::ViewBook {
                library,
                book_id: book_ids[0],
                format,
            })
        }
        "show-note" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            if segments.len() < 2 {
                return Err("Missing category or item in calibre://show-note URL.".into());
            }
            let (library, cat_seg, item_raw) = if segments.len() == 2 {
                (None, segments[0], segments[1].to_owned())
            } else {
                (
                    normalize_calibre_lib_id(segments[0]),
                    segments[1],
                    segments[2..].join("/"),
                )
            };
            let category = decode_calibre_segment(cat_seg).trim().to_owned();
            if category.is_empty() {
                return Err("Missing category in calibre://show-note URL.".into());
            }
            let decoded_item = percent_decode(&item_raw, false);
            let item = if let Some(hex) = decoded_item.strip_prefix("hex_") {
                let value = hex_decode_utf8(hex).ok_or_else(|| {
                    "Invalid hex-encoded item in calibre://show-note URL.".to_string()
                })?;
                let value = value.trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            } else if let Some(rest) = decoded_item.strip_prefix("val_") {
                let value = if let Some(hex) = rest
                    .strip_prefix("_hex_-")
                    .or_else(|| rest.strip_prefix("_hex_"))
                {
                    hex_decode_utf8(hex).ok_or_else(|| {
                        "Invalid hex-encoded item in calibre://show-note URL.".to_string()
                    })?
                } else {
                    rest.to_owned()
                };
                let value = value.trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            } else if let Some(digits) = decoded_item.strip_prefix("id_")
                && !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit())
            {
                let id = digits
                    .parse::<i64>()
                    .map_err(|_| "Invalid item id in calibre://show-note URL.".to_string())?;
                CalibreNoteItem::Id(id)
            } else {
                let value = decode_calibre_segment(&item_raw).trim().to_owned();
                if value.is_empty() {
                    return Err("Missing item name in calibre://show-note URL.".into());
                }
                CalibreNoteItem::Value(value)
            };
            Ok(CalibreUrlAction::ShowNote {
                library,
                category,
                item,
            })
        }
        "search" => {
            let segments: Vec<&str> = rest_raw.split('/').filter(|s| !s.is_empty()).collect();
            let library = segments
                .first()
                .and_then(|seg| normalize_calibre_lib_id(seg));
            let mut query = None;
            for (k, v) in &params {
                match k.to_ascii_lowercase().as_str() {
                    "eq" => {
                        if v.is_empty() {
                            query = Some(String::new());
                        } else if let Some(decoded) = hex_decode_utf8(v) {
                            query = Some(decoded);
                        } else {
                            return Err("Invalid hex-encoded query in calibre://search URL.".into());
                        }
                    }
                    "q" if query.is_none() => {
                        query = Some(v.clone());
                    }
                    _ => {}
                }
            }
            let virtual_library = parse_virtual_library_param(&params, "search")?;
            let query = query.unwrap_or_else(|| {
                if segments.len() > 1 {
                    segments[1..]
                        .iter()
                        .map(|s| decode_calibre_segment(s))
                        .collect::<Vec<_>>()
                        .join("/")
                } else {
                    String::new()
                }
            });
            Ok(CalibreUrlAction::Search {
                library,
                query,
                virtual_library,
            })
        }
        _ => Err(format!("Unsupported calibre:// action “{action}”.")),
    }
}

fn library_path_matches_id(path: &Path, id: &str) -> bool {
    if path == Path::new(id) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.eq_ignore_ascii_case(id) {
        return true;
    }
    name.replace(' ', "_")
        .eq_ignore_ascii_case(&id.replace(' ', "_"))
}

fn paths_same_library(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CliExit {
    Help,
    Version,
}

fn parse_cli_exit(args: impl IntoIterator<Item = std::ffi::OsString>) -> Option<CliExit> {
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            break;
        }
        if arg == "--library" || arg == "--with-library" {
            let _ = iter.next();
            continue;
        }
        if arg == "-h" || arg == "--help" {
            return Some(CliExit::Help);
        }
        if arg == "--version" {
            return Some(CliExit::Version);
        }
    }
    None
}

fn parse_cli_args(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> (Option<std::ffi::OsString>, Vec<PathBuf>) {
    let mut library = None;
    let mut files = Vec::new();
    let mut after_double_dash = false;
    while let Some(arg) = args.next() {
        if after_double_dash {
            if !arg.is_empty() {
                files.push(PathBuf::from(arg));
            }
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            continue;
        }
        if arg == "--library" || arg == "--with-library" {
            if let Some(val) = args.next()
                && !val.is_empty()
            {
                library = Some(val);
            }
            continue;
        }
        if let Some(val) =
            strip_os_prefix(&arg, "--library=").or_else(|| strip_os_prefix(&arg, "--with-library="))
        {
            if !val.is_empty() {
                library = Some(val);
            }
            continue;
        }
        if arg == "-h"
            || arg.as_encoded_bytes().starts_with(b"--")
            || arg.as_encoded_bytes().starts_with(b"-psn_")
        {
            continue;
        }
        if !arg.is_empty() {
            files.push(PathBuf::from(arg));
        }
    }
    (library, files)
}

impl State {
    fn init() -> Self {
        let mut state = Self::default();
        state.attach_ui_state(
            bindery_catalogue::preferences::bindery_state_dir().join("ui_state.json"),
        );
        state.tools.prefs.output_format = bindery_catalogue::preferences::output_format();
        state.recent_libraries = bindery_catalogue::preferences::recent_libraries();
        let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        let extra = rune::extra_args();
        let (cli_library, cli_files) = if extra.len() < raw_args.len() {
            parse_cli_args(extra.iter().map(std::ffi::OsString::from))
        } else {
            parse_cli_args(raw_args.into_iter())
        };
        if let Some(path) = cli_library
            .or_else(|| std::env::var_os("BINDERY_LIBRARY"))
            .or_else(|| bindery_catalogue::preferences::last_library().map(PathBuf::into_os_string))
        {
            match Library::open(Path::new(&path)) {
                Ok(lib) => {
                    let remembered = bindery_catalogue::preferences::remember(&lib.root);
                    state.set_library(lib);
                    if let Err(e) = remembered {
                        state.set_error(format!(
                            "Library opened, but Bindery couldn’t save it to your recent list ({e})."
                        ));
                    }
                }
                Err(e) => state.set_error(e),
            }
        }
        state.queue_startup_files(cli_files);
        state
    }

    pub(crate) fn queue_startup_files(&mut self, files: Vec<PathBuf>) {
        let mut existing = Vec::new();
        for path in files {
            if path.is_file() || path.is_dir() {
                existing.push(path);
            } else if let Some(raw) = path.to_str() {
                if is_calibre_url(raw) {
                    self.pending_calibre_urls.push(raw.to_owned());
                    self.pending_calibre_needs_prompt = true;
                } else if let Some(decoded) = decode_file_uri(raw)
                    && (decoded.is_file() || decoded.is_dir())
                {
                    existing.push(decoded);
                }
            }
        }
        if !existing.is_empty() && (self.library.is_some() || self.message.is_empty()) {
            self.pending_external_files.extend(existing);
        }
    }

    pub(crate) fn handle_open_files(&mut self, files: &[PathBuf]) {
        let mut book_files = Vec::new();
        let mut urls = Vec::new();
        for path in files {
            if path.is_file() {
                book_files.push(path.clone());
            } else if let Some(raw) = path.to_str() {
                if is_calibre_url(raw) {
                    urls.push(raw.to_owned());
                } else if is_file_uri(raw) {
                    if let Some(decoded) = decode_file_uri(raw) {
                        book_files.push(decoded);
                    }
                } else {
                    book_files.push(path.clone());
                }
            } else {
                book_files.push(path.clone());
            }
        }
        if !book_files.is_empty() {
            self.import(book_files);
        }
        for url in urls {
            self.handle_calibre_url(&url);
        }
    }

    pub(crate) fn clear_pending_calibre_urls(&mut self) {
        self.pending_calibre_urls.clear();
        self.pending_calibre_needs_prompt = false;
    }

    pub(crate) fn handle_calibre_url(&mut self, raw: &str) {
        let url = raw.trim();
        if url.is_empty() {
            return;
        }
        if self.busy || self.duplicate_review.is_some() {
            self.pending_calibre_urls.push(url.to_owned());
            self.pending_calibre_needs_prompt = true;
            return;
        }
        if let Some(ed) = self.editor.as_mut()
            && ed.is_dirty()
        {
            self.pending_calibre_urls.push(url.to_owned());
            self.pending_calibre_needs_prompt = false;
            ed.confirm_discard = true;
            return;
        }
        self.dispatch_calibre_url(url);
    }

    fn flush_pending_calibre_urls(&mut self) -> bool {
        if self.pending_calibre_urls.is_empty() || self.busy || self.duplicate_review.is_some() {
            return false;
        }
        if let Some(ed) = self.editor.as_mut() {
            if ed.is_dirty() {
                if self.pending_calibre_needs_prompt {
                    self.pending_calibre_needs_prompt = false;
                    ed.confirm_discard = true;
                    return true;
                }
                return false;
            }
            if !self.pending_calibre_needs_prompt {
                return false;
            }
        }
        self.pending_calibre_needs_prompt = false;
        let next = self.pending_calibre_urls.remove(0);
        self.dispatch_calibre_url(&next);
        true
    }

    fn resolve_calibre_library(&self, id: &str) -> Option<PathBuf> {
        if let Some(lib) = &self.library
            && library_path_matches_id(&lib.root, id)
        {
            return Some(lib.root.clone());
        }
        for path in &self.recent_libraries {
            if library_path_matches_id(path, id) && path.join("metadata.db").is_file() {
                return Some(path.clone());
            }
        }
        for path in bindery_catalogue::preferences::recent_libraries() {
            if library_path_matches_id(&path, id) && path.join("metadata.db").is_file() {
                return Some(path);
            }
        }
        let direct = PathBuf::from(id);
        if direct.join("metadata.db").is_file() {
            return Some(direct);
        }
        None
    }

    fn dispatch_calibre_url(&mut self, raw: &str) {
        match parse_calibre_url(raw) {
            Ok(action) => self.apply_calibre_action(action),
            Err(err) => self.set_error(err),
        }
    }

    fn apply_calibre_action(&mut self, mut action: CalibreUrlAction) {
        if let Some(lib_id) = action.take_library() {
            let Some(target) = self.resolve_calibre_library(&lib_id) else {
                self.set_error(format!("No known library matching “{lib_id}”."));
                return;
            };
            if !self
                .root()
                .is_some_and(|cur| paths_same_library(&cur, &target))
            {
                self.pending_calibre_action = Some(action);
                self.open_library_path(target, false);
                return;
            }
        }
        match action {
            CalibreUrlAction::SwitchLibrary { library } => {
                if library == "_" {
                    if self.library.is_none() {
                        self.set_error("No library is currently open.");
                    }
                    return;
                }
                let Some(target) = self.resolve_calibre_library(&library) else {
                    self.set_error(format!("No known library matching “{library}”."));
                    return;
                };
                if self
                    .root()
                    .is_some_and(|cur| paths_same_library(&cur, &target))
                {
                    self.clear_message();
                } else {
                    self.open_library_path(target, false);
                }
            }
            CalibreUrlAction::SwitchLibraryByPath { path } => {
                if self
                    .root()
                    .is_some_and(|cur| paths_same_library(&cur, &path))
                {
                    self.clear_message();
                } else {
                    self.open_library_path(path, false);
                }
            }
            CalibreUrlAction::ShowBook {
                library: _,
                book_ids,
                virtual_library,
            } => {
                let Some(lib) = &self.library else {
                    self.set_error("Open a library before opening a calibre:// book link.");
                    return;
                };
                let valid_ids: Vec<i64> = book_ids
                    .iter()
                    .copied()
                    .filter(|id| lib.books.iter().any(|b| b.id == *id))
                    .collect();
                if valid_ids.is_empty() {
                    self.set_error(format!(
                        "Book #{} was not found in this library.",
                        book_ids[0]
                    ));
                    return;
                }
                let resolved_vl =
                    match resolve_calibre_virtual_library(lib, virtual_library.as_deref(), true) {
                        Ok(vl) => vl,
                        Err(err) => {
                            self.set_error(err);
                            return;
                        }
                    };
                let all_visible = |state: &Self, ids: &[i64]| -> bool {
                    let Some(lib) = &state.library else {
                        return false;
                    };
                    ids.iter()
                        .all(|id| state.matches.iter().any(|&i| lib.books[i].id == *id))
                };
                self.leave_transient_screens();
                self.close_devices();
                self.close_tools();
                self.bulk_panel = None;
                match resolved_vl {
                    ResolvedVirtualLibrary::Clear => self.active_virtual_library = None,
                    ResolvedVirtualLibrary::Preserve => {}
                    ResolvedVirtualLibrary::Select(name) => {
                        self.active_virtual_library = Some(name);
                    }
                }
                self.select(Some(valid_ids[0]));
                self.filter();
                if !all_visible(self, &valid_ids) {
                    self.query = TextEdit::new("");
                    self.tag_filters.clear();
                    self.on_device_only = false;
                    self.select(Some(valid_ids[0]));
                    self.filter();
                }
                if !all_visible(self, &valid_ids) && self.active_virtual_library.is_some() {
                    self.active_virtual_library = None;
                    self.select(Some(valid_ids[0]));
                    self.filter();
                }
                if valid_ids.len() > 1 {
                    self.set_selected_books(valid_ids.iter().copied());
                    self.last_checked = valid_ids.last().copied();
                }
                self.clear_message();
            }
            CalibreUrlAction::BookDetails {
                library: _,
                book_id,
            } => {
                let Some(lib) = &self.library else {
                    self.set_error("Open a library before opening a calibre:// book link.");
                    return;
                };
                if !lib.books.iter().any(|b| b.id == book_id) {
                    self.set_error(format!("Book #{book_id} was not found in this library."));
                    return;
                }
                self.reveal_library_book(book_id);
                self.details_visible = true;
            }
            CalibreUrlAction::ViewBook {
                library: _,
                book_id,
                format,
            } => {
                let Some(lib) = &self.library else {
                    self.set_error("Open a library before opening a calibre:// book link.");
                    return;
                };
                let Some(book) = lib.books.iter().find(|b| b.id == book_id) else {
                    self.set_error(format!("Book #{book_id} was not found in this library."));
                    return;
                };
                if book.formats.is_empty() {
                    self.set_error(format!("Book #{book_id} has no ebook formats to open."));
                    return;
                }
                let fmt_idx = if let Some(req_fmt) = format.as_deref() {
                    let Some(idx) = book
                        .formats
                        .iter()
                        .position(|f| f.name.eq_ignore_ascii_case(req_fmt))
                    else {
                        self.set_error(format!(
                            "Book #{book_id} does not have a {} format.",
                            req_fmt.to_uppercase()
                        ));
                        return;
                    };
                    idx
                } else {
                    0
                };
                self.reveal_library_book(book_id);
                self.format = fmt_idx;
                self.pending_view_book = Some(book_id);
            }
            CalibreUrlAction::ShowNote {
                library: _,
                category,
                item,
            } => {
                let Some(lib) = &self.library else {
                    self.set_error("Open a library before opening a calibre:// note link.");
                    return;
                };
                let normalized = category.to_ascii_lowercase();
                let (field, field_label) = match normalized.as_str() {
                    "authors" | "author" => ("authors".to_owned(), "Authors".to_owned()),
                    "tags" | "tag" => ("tags".to_owned(), "Tags".to_owned()),
                    "series" => ("series".to_owned(), "Series".to_owned()),
                    "publisher" | "publishers" => ("publisher".to_owned(), "Publisher".to_owned()),
                    "languages" | "language" => ("languages".to_owned(), "Languages".to_owned()),
                    "rating" | "ratings" | "formats" | "identifiers" => {
                        self.set_error(format!("Category “{category}” does not support notes."));
                        return;
                    }
                    _ => {
                        let custom_lookup =
                            category.strip_prefix('_').map(|rest| format!("#{rest}"));
                        let Some(col) = lib.custom_columns.iter().find(|c| {
                            c.key.eq_ignore_ascii_case(&category)
                                || custom_lookup
                                    .as_deref()
                                    .is_some_and(|alt| c.key.eq_ignore_ascii_case(alt))
                        }) else {
                            self.set_error(format!(
                                "Unknown category “{category}” in calibre://show-note URL."
                            ));
                            return;
                        };
                        if !ui::category_supports_notes(&col.key, Some(col)) {
                            self.set_error(format!(
                                "Category “{}” does not support notes.",
                                col.name
                            ));
                            return;
                        }
                        (col.key.clone(), col.name.clone())
                    }
                };
                let value = match item {
                    CalibreNoteItem::Value(v) => v,
                    CalibreNoteItem::Id(item_id) => {
                        let root = lib.root.clone();
                        match bindery_catalogue::notes::item_value(&root, &field, item_id) {
                            Ok(Some(v)) => v,
                            Ok(None) => {
                                self.set_error(format!(
                                    "{field_label} item #{item_id} was not found in this library."
                                ));
                                return;
                            }
                            Err(e) => {
                                self.set_error(format!(
                                    "Could not resolve {field_label} item #{item_id}: {e}"
                                ));
                                return;
                            }
                        }
                    }
                };
                self.leave_transient_screens();
                self.close_devices();
                self.close_tools();
                self.open_category_note_dialog(&field, &field_label, &value);
            }
            CalibreUrlAction::Search {
                library: _,
                query,
                virtual_library,
            } => {
                let Some(lib) = &self.library else {
                    self.set_error("Open a library before running a calibre:// search link.");
                    return;
                };
                let resolved_vl =
                    match resolve_calibre_virtual_library(lib, virtual_library.as_deref(), false) {
                        Ok(vl) => vl,
                        Err(err) => {
                            self.set_error(err);
                            return;
                        }
                    };
                self.leave_transient_screens();
                self.close_devices();
                self.close_tools();
                self.tag_filters.clear();
                self.on_device_only = false;
                match resolved_vl {
                    ResolvedVirtualLibrary::Clear => self.active_virtual_library = None,
                    ResolvedVirtualLibrary::Preserve => {}
                    ResolvedVirtualLibrary::Select(name) => {
                        self.active_virtual_library = Some(name);
                    }
                }
                self.query = TextEdit::new(query);
                self.filter();
                self.clear_message();
            }
        }
    }

    pub(crate) fn attach_ui_state(&mut self, path: PathBuf) {
        let prefs = rune::prefs::Prefs::at(path);
        self.apply_ui_state(UiState::from_prefs(&prefs));
        self.last_saved_ui_state = Some(self.ui_state_snapshot());
        self.ui_prefs = Some(prefs);
    }

    fn apply_ui_state(&mut self, saved: UiState) {
        self.theme_override = saved.theme_override;
        self.cover_grid = saved.cover_grid;
        self.details_visible = saved.details_visible;
        self.tag_browser_open = saved.tag_browser_open;
        self.tag_browser_sort_count = saved.tag_browser_sort_count;
        self.tag_browser_match_any = saved.tag_browser_match_any;
        self.order = Sort::ALL
            .into_iter()
            .find(|c| c.names().0 == saved.sort_order)
            .unwrap_or(Sort::Title);
        self.sort_desc = saved.sort_desc;
        self.list_columns = saved.list_columns;
        self.tag_split = if saved.tag_split.is_finite() {
            saved.tag_split.clamp(0.10, 0.50)
        } else {
            0.21
        };
        self.details_split = if saved.details_split.is_finite() {
            saved.details_split.clamp(0.30, 0.90)
        } else {
            0.68
        };
        self.sync_table_columns();
        self.sync_table_sort();
    }

    fn ui_state_snapshot(&self) -> UiState {
        let round2 = |v: f32| (v * 100.0).round() / 100.0;
        UiState {
            theme_override: self.theme_override,
            cover_grid: self.cover_grid,
            details_visible: self.details_visible,
            tag_browser_open: self.tag_browser_open,
            tag_browser_sort_count: self.tag_browser_sort_count,
            tag_browser_match_any: self.tag_browser_match_any,
            sort_order: self.order.names().0.to_owned(),
            sort_desc: self.sort_desc,
            list_columns: self.list_columns.clone(),
            tag_split: round2(self.tag_split.clamp(0.10, 0.50)),
            details_split: round2(self.details_split.clamp(0.30, 0.90)),
        }
    }

    pub(crate) fn save_ui_state_if_changed(&mut self) {
        let current = self.ui_state_snapshot();
        if self.last_saved_ui_state.as_ref() != Some(&current)
            && let Some(prefs) = self.ui_prefs.as_mut()
        {
            current.save_to_prefs(self.last_saved_ui_state.as_ref(), prefs);
            self.last_saved_ui_state = Some(current);
        }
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
        self.last_announced_message.clear();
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

    fn record_recent_library(&mut self, path: &Path) {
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
        let extra_cats = catalogue::collect_extra_categories(&lib, &all_indices);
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
            self.leave_transient_screens();
            self.conversion_visible = false;
            self.format = 0;
            self.devices.disconnect();
            if self.library.is_some() {
                self.pending_external_files.clear();
                self.pending_external_needs_prompt = false;
            }
            self.cancel_repair_in_flight();
            let prefs = std::mem::take(&mut self.tools.prefs);
            self.tools = Default::default();
            self.tools.prefs = prefs;
            self.selected = None;
            self.clear_selection();
            self.saved_searches_open = false;
            self.details_description_expanded = false;
            self.details_tags_expanded = false;
            self.tag_filters.clear();
            self.tag_browser_filter = TextEdit::new("");
            self.tag_browser_expanded_partitions.clear();
            self.tag_browser_collapsed_nodes.clear();
            self.cover_loader.cancel();
            self.grid_cover_loader.cancel();
            self.repair_cover_loader.cancel();
            self.trash_loader.cancel();
            self.page_scan_loader.cancel();
            self.on_device_only = false;
            self.drop_hover_library = false;
            self.active_virtual_library = None;
            self.pending_edit_book = None;
            self.query = TextEdit::new("");
        } else {
            let valid: BTreeSet<i64> = lib.books.iter().map(|b| b.id).collect();
            self.selected_books.retain(|id| valid.contains(id));
            self.selected_book_order.retain(|id| valid.contains(id));
            if self.last_checked.is_some_and(|id| !valid.contains(&id)) {
                self.last_checked = None;
            }
            if self.selected_books.is_empty() {
                self.bulk_panel = None;
                self.last_checked = None;
                self.bulk_convert_combo.close();
            } else if self.selected_books.len() < 2 && self.bulk_panel == Some(BulkPanel::Merge) {
                self.bulk_panel = None;
            }
            if let Some(vl) = &self.active_virtual_library
                && !lib.virtual_libraries.contains_key(vl)
            {
                self.active_virtual_library = None;
            }
            if lib.saved_searches.is_empty() {
                self.saved_searches_open = false;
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
                    "identifiers" => Some(&extra_cats.identifiers),
                    "user_categories" => Some(&extra_cats.user_categories),
                    k if k.starts_with('#') => cats.custom.get(k).map(Vec::as_slice),
                    _ => None,
                };
                items.is_some_and(|list| {
                    list.iter().any(|(v, _)| v == value)
                        || (lib.is_hierarchical(field)
                            && catalogue::has_hierarchical_descendant(
                                list,
                                value,
                                lib.hierarchy_separator(field),
                            ))
                })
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
                .custom_selects
                .retain(|k, _| valid_editable_custom.contains(k.as_str()));
            self.tools
                .bulk
                .custom_clears
                .retain(|k| valid_editable_custom.contains(k.as_str()));
            let valid_sr_src_custom: BTreeSet<&str> = lib
                .custom_columns
                .iter()
                .filter(|c| crate::bulk_edit::is_sr_source_custom(c))
                .map(|c| c.key.as_str())
                .collect();
            if self.tools.bulk.sr_field.starts_with('#')
                && !valid_sr_src_custom.contains(self.tools.bulk.sr_field.as_str())
            {
                self.tools.bulk.sr_field = "title".into();
            }
            let sr_field_readonly = self.tools.bulk.sr_field == crate::bulk_edit::SR_TEMPLATE_FIELD
                || (self.tools.bulk.sr_field.starts_with('#')
                    && !valid_editable_custom.contains(self.tools.bulk.sr_field.as_str()));
            if self
                .tools
                .bulk
                .sr_dest
                .as_deref()
                .is_some_and(|d| d.starts_with('#') && !valid_editable_custom.contains(d))
                || (sr_field_readonly && self.tools.bulk.sr_dest.is_none())
            {
                self.tools.bulk.sr_dest = sr_field_readonly.then(|| "title".into());
            }
            self.tools
                .bulk
                .retain_valid_sr_steps(&valid_sr_src_custom, &valid_editable_custom);
        }
        self.tools
            .bulk
            .sync_half_star_ratings(&lib.root, &lib.custom_columns);
        self.pending_refresh = false;
        self.record_recent_library(&lib.root);
        self.tag_browser_partition =
            catalogue::TagBrowserPartitionConfig::load(lib.tag_browser_dont_collapse.as_deref());
        self.all_categories = cats;
        self.scoped_categories = None;
        self.all_extra_categories = extra_cats;
        self.scoped_extra_categories = None;
        self.library = Some(lib);
        self.sync_table_columns();
        self.grid_covers.clear();
        self.refresh_on_device_ids();
        self.tools.check_report = None;
        self.tools.duplicate_groups = None;
        self.tools.bulk.clear_sr_preview();
        self.tools.bulk.confirm = None;
        self.format_change = None;
        self.confirming_removal = false;
        if switching_root
            || self
                .category_meta_dialog
                .as_ref()
                .is_some_and(|dlg| !dlg.loaded || dlg.input.text == dlg.original)
        {
            self.category_meta_dialog = None;
        }
        self.pending_page_scan = None;
        self.reset_repair();
        if self.tools_visible {
            self.refresh_trash();
        }
        self.editor = None;
        let prev_selected = self.selected;
        self.filter();
        if self.selected == prev_selected {
            self.load_cover();
        }
        if !self.selected_format_convertible() {
            self.conversion_visible = false;
            self.convert_target_combo.close();
        }
        if self.bulk_panel == Some(BulkPanel::Convert) && !self.any_selected_book_convertible() {
            self.bulk_panel = None;
            self.bulk_convert_combo.close();
        }
        if let Some(ed) = preserved_editor {
            self.editor = Some(ed);
        } else if let Some(target_id) = self.pending_edit_book.take()
            && self
                .library
                .as_ref()
                .is_some_and(|l| l.books.iter().any(|b| b.id == target_id))
        {
            if let Some(pos) = self.library.as_ref().and_then(|l| {
                self.matches
                    .iter()
                    .position(|&i| l.books[i].id == target_id)
            }) {
                let next_page = pos / PAGE_SIZE;
                if next_page != self.page {
                    self.page = next_page;
                    self.refresh_grid_covers();
                }
            }
            self.select(Some(target_id));
            self.edit();
        }
        if let Some(action) = self.pending_calibre_action.take() {
            self.apply_calibre_action(action);
        }
        self.library_device_connections();
        self.schedule_page_scan();
    }

    pub(crate) fn schedule_page_scan(&mut self) {
        if !self.page_scan_enabled {
            return;
        }
        let Some(root) = self.root() else {
            self.page_scan_loader.cancel();
            self.pending_page_scan = None;
            return;
        };
        self.page_scan_loader.request(root, |root| {
            let updated = bindery_catalogue::scan_pages(&root, &[]).unwrap_or(0);
            let mut pages = BTreeMap::new();
            if updated > 0
                && let Ok(lib) = Library::open(&root)
            {
                for book in lib.books {
                    if let Some(vals) = book.extra.get("pages") {
                        pages.insert(book.id, vals.clone());
                    }
                }
            }
            PageScanLoaded { root, pages }
        });
    }

    pub(crate) fn recount_pages_for(&mut self, ids: Vec<i64>) {
        if self.busy || ids.is_empty() {
            return;
        }
        let Some(root) = self.root() else { return };
        self.page_scan_loader.cancel();
        self.pending_page_scan = None;
        let requested: BTreeSet<i64> = ids.iter().copied().collect();
        let count = requested.len();
        self.run("Recounting pages…", move || {
            bindery_catalogue::scan_pages(&root, &ids).map_err(|e| e.to_string())?;
            let lib = Library::open(&root)?;
            let counted = lib
                .books
                .iter()
                .filter(|b| requested.contains(&b.id) && catalogue::book_pages(b).is_some())
                .count();
            let (msg, level) = if counted == 0 {
                (
                    format!(
                        "No readable pages found in {}.",
                        theme::plural(count, "selected book", "selected books")
                    ),
                    theme::StatusLevel::Info,
                )
            } else {
                (
                    format!(
                        "Recounted pages for {}.",
                        theme::plural(counted, "book", "books")
                    ),
                    theme::StatusLevel::Success,
                )
            };
            Ok(Update::Catalogue(lib, msg, level))
        });
    }

    fn open_category_meta_dialog(
        &mut self,
        kind: CategoryMetaKind,
        field: &str,
        field_label: &str,
        value: &str,
    ) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        let field_owned = field.to_owned();
        let value_owned = value.to_owned();
        self.category_meta_dialog = Some(CategoryMetaDialog {
            kind,
            field: field_owned.clone(),
            field_label: field_label.to_owned(),
            value: value_owned.clone(),
            input: TextEdit::new(""),
            original: String::new(),
            loaded: false,
            error: None,
        });
        let label = match kind {
            CategoryMetaKind::Link => "Loading category link…",
            CategoryMetaKind::Note => "Loading category note…",
        };
        self.run(label, move || match kind {
            CategoryMetaKind::Link => {
                let link = bindery_catalogue::links::get(&root, &field_owned, &value_owned)
                    .map_err(|e| e.to_string())?;
                Ok(Update::CategoryLinkLoaded(
                    root,
                    field_owned,
                    value_owned,
                    link,
                ))
            }
            CategoryMetaKind::Note => {
                let note = bindery_catalogue::notes::get(&root, &field_owned, &value_owned)
                    .map_err(|e| e.to_string())?;
                Ok(Update::CategoryNoteLoaded(
                    root,
                    field_owned,
                    value_owned,
                    note,
                ))
            }
        });
    }

    pub(crate) fn open_category_link_dialog(
        &mut self,
        field: &str,
        field_label: &str,
        value: &str,
    ) {
        self.open_category_meta_dialog(CategoryMetaKind::Link, field, field_label, value);
    }

    pub(crate) fn open_category_note_dialog(
        &mut self,
        field: &str,
        field_label: &str,
        value: &str,
    ) {
        self.open_category_meta_dialog(CategoryMetaKind::Note, field, field_label, value);
    }

    pub(crate) fn save_category_meta_dialog(&mut self, clear: bool) {
        if self.busy {
            return;
        }
        let (Some(root), Some(dlg)) = (self.root(), self.category_meta_dialog.as_mut()) else {
            return;
        };
        if !dlg.loaded {
            return;
        }
        dlg.error = None;
        let kind = dlg.kind;
        let field = dlg.field.clone();
        let value = dlg.value.clone();
        let text = if clear {
            String::new()
        } else {
            dlg.input.text.trim().to_owned()
        };
        self.saving_category_meta = true;
        match kind {
            CategoryMetaKind::Link => {
                let status = if text.is_empty() {
                    "Clearing category link…"
                } else {
                    "Saving category link…"
                };
                self.run(status, move || {
                    let updated = bindery_catalogue::links::set(&root, &field, &value, &text)
                        .map_err(|e| e.to_string())?;
                    if !updated {
                        return Err(format!("“{value}” was not found in this library."));
                    }
                    let msg = if text.is_empty() {
                        format!("Cleared link for “{value}”.")
                    } else {
                        format!("Saved link for “{value}”.")
                    };
                    Ok(Update::CategoryMetaSaved(root, None, msg))
                });
            }
            CategoryMetaKind::Note => {
                let status = if text.is_empty() {
                    "Deleting category note…"
                } else {
                    "Saving category note…"
                };
                self.run(status, move || {
                    let updated = if text.is_empty() {
                        bindery_catalogue::notes::delete(&root, &field, &value)
                    } else {
                        bindery_catalogue::notes::set(&root, &field, &value, &text, None)
                    }
                    .map_err(|e| e.to_string())?;
                    if !updated {
                        return Err(format!("“{value}” was not found in this library."));
                    }
                    let msg = if text.is_empty() {
                        format!("Deleted note for “{value}”.")
                    } else {
                        format!("Saved note for “{value}”.")
                    };
                    Ok(Update::CategoryMetaSaved(
                        root.clone(),
                        Some(Library::open(&root)?),
                        msg,
                    ))
                });
            }
        }
    }

    fn root(&self) -> Option<PathBuf> {
        self.library.as_ref().map(|l| l.root.clone())
    }

    fn book(&self) -> Option<&Book> {
        let id = self.selected?;
        self.library.as_ref()?.books.iter().find(|b| b.id == id)
    }

    pub(crate) fn first_convertible_format_index(&self) -> Option<usize> {
        let book = self.book()?;
        book.formats
            .iter()
            .position(|f| format_is_convertible(&f.name))
    }

    pub(crate) fn selected_format_convertible(&self) -> bool {
        self.book().is_some_and(|book| {
            let fmt_idx = self.format.min(book.formats.len().saturating_sub(1));
            book.formats
                .get(fmt_idx)
                .is_some_and(|f| format_is_convertible(&f.name))
        })
    }

    pub(crate) fn open_conversion_panel(&mut self, toggle: bool) -> bool {
        let Some(convertible_idx) = self.first_convertible_format_index() else {
            return false;
        };
        let had_attachments = self.attachments.take().is_some();
        let format_convertible = self.selected_format_convertible();
        if !format_convertible {
            self.format = convertible_idx;
        }
        if !toggle || !self.details_visible || had_attachments || !format_convertible {
            self.details_visible = true;
            self.conversion_visible = true;
        } else {
            self.conversion_visible = !self.conversion_visible;
            if !self.conversion_visible {
                self.convert_target_combo.close();
            }
        }
        true
    }

    fn select(&mut self, id: Option<i64>) {
        self.selected = id;
        self.sync_table_selection();
        self.confirming_removal = false;
        self.details_description_expanded = false;
        self.details_tags_expanded = false;
        self.cover_lightbox = false;
        self.cover_full = None;
        self.load_cover();
        self.attachments = None;
        self.format_change = None;
        self.format = 0;
        self.conversion_visible = false;
        self.convert_target_combo.close();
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
        for &i in self.page_items() {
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

    pub(crate) fn poll_job(&mut self, tx: &mut Tx) -> bool {
        let Some(res) = self.job.take() else {
            return false;
        };
        self.busy = false;
        self.apply_update(res, Some(tx));
        self.library_device_connections();
        self.flush_pending_external_files();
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
            self.cover_bytes = loaded.bytes.clone();
            if self.cover_bytes.is_none() {
                self.cover_lightbox = false;
            }
            self.cover = loaded
                .bytes
                .and_then(|bytes| self.images.as_ref().map(|c| c.load_scaled(bytes, 190., 2.)));
            self.cover_full = if self.cover_lightbox {
                self.cover_bytes
                    .as_ref()
                    .zip(self.images.as_ref())
                    .map(|(bytes, c)| c.load(bytes.clone()))
            } else {
                None
            };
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
                    .map(|lib| self.page_items().iter().map(|&i| lib.books[i].id).collect())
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
        if self.pending_refresh && !self.busy && self.editor.is_none() {
            self.pending_refresh = false;
            self.refresh();
            return true;
        }
        false
    }

    pub(crate) fn flush_pending_external_files(&mut self) -> bool {
        if self.pending_external_files.is_empty() || self.busy || self.duplicate_review.is_some() {
            return false;
        }
        if let Some(ed) = self.editor.as_mut() {
            if ed.is_dirty() {
                if self.pending_external_needs_prompt {
                    self.pending_external_needs_prompt = false;
                    ed.confirm_discard = true;
                    return true;
                }
                return false;
            }
            if !self.pending_external_needs_prompt {
                return false;
            }
        }
        self.pending_external_needs_prompt = false;
        let files = std::mem::take(&mut self.pending_external_files);
        self.import(files);
        true
    }

    fn flush_pending_page_scan(&mut self) -> bool {
        if self.busy || self.editor.is_some() {
            return false;
        }
        let Some(scanned) = self.pending_page_scan.take() else {
            return false;
        };
        if scanned.pages.is_empty() || self.root().as_deref() != Some(scanned.root.as_path()) {
            return false;
        }
        if let Some(lib) = self.library.as_mut() {
            for book in &mut lib.books {
                if let Some(vals) = scanned.pages.get(&book.id) {
                    book.extra.insert("pages".into(), vals.clone());
                }
            }
        }
        if self.order == Sort::Pages || self.active_filters_reference_pages() {
            if self.active_virtual_library_references_pages() {
                self.scoped_categories = None;
                self.scoped_extra_categories = None;
            }
            self.filter();
        }
        true
    }

    pub(crate) fn poll_background_loads(&mut self) -> bool {
        let mut changed = self.poll_cover_loaders();
        if let Some(res) = self.trash_loader.take() {
            match res {
                Ok(loaded) => {
                    if self.root().as_deref() == Some(loaded.root.as_path()) {
                        self.tools.set_trash(loaded.formats, loaded.ids);
                    }
                }
                Err(m) if !self.busy => self.set_error(m),
                Err(_) => {}
            }
            changed = true;
        }
        if let Some(loaded) = self.prefs_loader.take() {
            self.apply_loaded_prefs(*loaded);
            changed = true;
        }
        if let Some(scanned) = self.page_scan_loader.take()
            && !scanned.pages.is_empty()
            && self.root().as_deref() == Some(scanned.root.as_path())
        {
            self.pending_page_scan = Some(scanned);
        }
        if self.flush_pending_page_scan() {
            changed = true;
        }
        if self.flush_pending_calibre_urls() {
            changed = true;
        }
        if self.flush_pending_external_files() {
            changed = true;
        }
        if self.flush_pending_refresh() {
            changed = true;
        }
        changed
    }

    fn apply_update(&mut self, res: Result<Update>, tx: Option<&mut Tx>) {
        let was_saving_category_meta = std::mem::take(&mut self.saving_category_meta);
        let update = match res {
            Ok(update) => update,
            Err(m) => {
                self.saving_editor = false;
                self.pending_edit_book = None;
                self.pending_calibre_action = None;
                if let Some(dlg) = self.category_meta_dialog.as_mut() {
                    if !dlg.loaded {
                        self.category_meta_dialog = None;
                    } else if was_saving_category_meta {
                        dlg.error = Some(m.clone());
                    }
                }
                self.set_error(m);
                return;
            }
        };
        match update {
            Update::Duplicates(lib, batch) => {
                self.set_library(lib);
                self.set_status(batch.summary(), batch.status_level());
                self.duplicate_review = (!batch.pending.is_empty()).then_some(batch);
            }
            Update::Catalogue(lib, message, level) => {
                let ran_calibre_action = self.pending_calibre_action.is_some();
                self.set_library(lib);
                let calibre_action_owns_status = ran_calibre_action
                    && (message.is_empty() || !self.message.is_empty() || self.busy);
                if !(message.is_empty() && self.busy) && !calibre_action_owns_status {
                    self.set_status(message, level);
                }
            }
            Update::CreatedEmptyBook(lib, id) => {
                self.pending_edit_book = Some(id);
                self.set_library(lib);
                self.set_success("Empty book added. Edit its details and save changes.");
            }
            Update::LibraryCheck(report) => self.apply_library_check(report),
            Update::DeviceSendPrompt(prompt) => self.present_conversion_prompt(*prompt),
            Update::DeviceConverted(library, job, warning) => {
                self.device_converted(library, job, warning)
            }
            Update::AddingPrefsSaved(restored) => {
                self.tools.prefs.adding_dirty = false;
                self.set_success(if restored {
                    "Restored default adding books preferences."
                } else {
                    "Saved adding books preferences."
                });
            }
            Update::ConversionPrefsSaved(fmt, auto_convert, restored) => {
                self.tools.prefs.output_format = fmt;
                self.tools.prefs.auto_convert = auto_convert;
                self.devices.auto_convert = auto_convert;
                self.tools.prefs.conversion_dirty = false;
                self.set_success(if restored {
                    "Restored default conversion preferences."
                } else {
                    "Saved conversion preferences."
                });
            }
            Update::MetadataPrefsSaved(restored) => {
                self.tools.prefs.metadata_dirty = false;
                self.set_success(if restored {
                    "Restored default metadata download preferences."
                } else {
                    "Saved metadata download preferences."
                });
            }
            Update::ExportPrefsSaved(template, single_dir, restored) => {
                let prefs = &mut self.tools.prefs;
                prefs.export_original_template = template;
                prefs.export_single_dir = single_dir;
                if prefs.export_all_formats {
                    prefs.export_formats.clear();
                }
                prefs.export_saved_formats.clone_from(&prefs.export_formats);
                prefs.export_dirty = false;
                self.set_success(if restored {
                    "Restored default export preferences."
                } else {
                    "Saved export preferences."
                });
            }
            Update::CalibreMigrated(report) => self.calibre_migrated(report),
            Update::DriverPrefsSaved => {
                self.devices.close_driver_editor();
                self.devices.refresh_reading_apps();
                self.set_success("Saved transfer settings.");
            }
            Update::ReadingAppSaved(transport, app, msg) => {
                self.devices.set_reading_app(transport, app);
                self.set_success(msg);
            }
            Update::WirelessStarted(service) => {
                self.on_wireless_started(*service);
            }
            Update::WirelessAutostart(desired) => self.apply_wireless_autostart(desired),
            Update::WirelessRenamed(generation, name) => {
                if self
                    .devices
                    .apply_wireless_renamed(generation, name.clone())
                {
                    self.set_success(format!("Renamed device to “{name}”."));
                }
            }
            Update::ReplaceDuplicateFormats(value) => {
                if let Some(batch) = self.duplicate_review.as_mut() {
                    batch.replace = value;
                }
                self.set_success(if value {
                    "Existing duplicate formats will be replaced."
                } else {
                    "Existing duplicate formats will be kept."
                });
            }
            Update::BulkSrPreview(single, steps) => {
                let empty = single.is_empty() && steps.is_empty();
                self.tools.bulk.sr_preview = single;
                self.tools.bulk.sr_step_preview = steps;
                if empty {
                    self.set_info("No books matched the preview.");
                } else {
                    self.clear_message();
                }
            }
            Update::BulkSrQueriesSaved(queries, selected, msg) => {
                self.tools.bulk.sr_saved_queries = queries;
                self.tools.bulk.sr_saved_loaded = true;
                self.tools.bulk.sr_selected_preset = selected.clone();
                if let Some(name) = selected {
                    self.tools.bulk.sr_preset_name = TextEdit::new(name);
                } else {
                    self.tools.bulk.sr_preset_name = TextEdit::new("");
                }
                self.set_success(msg);
            }
            Update::XteinkMatch(matched) => self.apply_xteink_match(matched),
            Update::Xteink(response) => self.apply_xteink(response),
            Update::XteinkSaved(settings) => self.apply_xteink_saved(settings),
            Update::Mtp(response) => self.apply_mtp(response),
            Update::Folder(dir, books, model, msg, level) => {
                self.devices.set_mounted_folder(dir, books, model);
                self.sync_on_device_filter();
                self.set_status(msg, level);
            }
            Update::StorageRenamed(dir, name) => {
                if self.devices.folder.as_ref() == Some(&dir)
                    && let Some(model) = &mut self.devices.model
                {
                    model.name = name;
                    self.devices.storage_edit = None;
                    self.set_status("Storage renamed.", crate::theme::StatusLevel::Success);
                }
            }
            Update::FolderEjected(msg) => {
                self.devices.disconnect_folder();
                self.sync_on_device_filter();
                self.set_info(msg);
            }
            Update::FullText(results) => self.text_results(results),
            Update::ReaderAnnotations(library, items, notice, level) => {
                if self.root().as_deref() == Some(library.root.as_path()) {
                    let root = library.root.clone();
                    self.set_library(library);
                    self.annotations_loaded(&root, items, Some((notice, level)), false);
                }
            }
            Update::Annotations(root, items, notice, clear_draft) => {
                self.annotations_loaded(&root, items, notice, clear_draft)
            }
            Update::Lookup(book_id, query, result) => self.received_lookup(book_id, query, result),
            Update::ExtractedMetadata(book_id, fmt_name, meta) => {
                self.apply_extracted_metadata(book_id, fmt_name, *meta)
            }
            Update::CoverDraftReady(book_id, path, msg) => {
                self.apply_cover_draft(book_id, path, msg)
            }
            Update::CoverClipboardReady(clip_img) => {
                if let Some(tx) = tx {
                    tx.copy_rich(rune::ClipboardContent::default().with_image(clip_img));
                    if let Some(ed) = self.editor.as_mut() {
                        ed.copy_cover_state
                            .trigger_tx(rune_kit::CopyButton::DEFAULT_DURATION, tx);
                    }
                    self.set_success("Copied cover image to clipboard.");
                }
            }
            Update::AuthorSortComputed(book_id, sort) => self.apply_author_sort(book_id, sort),
            Update::CategoryLinkLoaded(root, field, value, link) => {
                if self.root().as_deref() == Some(root.as_path())
                    && let Some(dlg) = self.category_meta_dialog.as_mut()
                    && dlg.kind == CategoryMetaKind::Link
                    && dlg.field == field
                    && dlg.value == value
                {
                    let raw = link.unwrap_or_default();
                    dlg.input = TextEdit::new(&raw);
                    dlg.original = raw;
                    dlg.loaded = true;
                    dlg.error = None;
                }
                self.clear_message();
            }
            Update::CategoryNoteLoaded(root, field, value, note) => {
                if self.root().as_deref() == Some(root.as_path())
                    && let Some(dlg) = self.category_meta_dialog.as_mut()
                    && dlg.kind == CategoryMetaKind::Note
                    && dlg.field == field
                    && dlg.value == value
                {
                    let raw = note.map(|n| n.html).unwrap_or_default();
                    dlg.input = TextEdit::new(&raw);
                    dlg.original = raw;
                    dlg.loaded = true;
                    dlg.error = None;
                }
                self.clear_message();
            }
            Update::CategoryMetaSaved(root, refreshed, msg) => {
                if self.root().as_deref() == Some(root.as_path()) {
                    self.category_meta_dialog = None;
                    if let Some(lib) = refreshed {
                        self.set_library(lib);
                    }
                    self.set_success(msg);
                }
            }
            Update::Repair(path, result) => self.received_repair(path, result),
            Update::RepairSettingsLoaded(configured, model_status) => {
                self.on_repair_settings_loaded(configured, model_status)
            }
            Update::RepairKeySaved(cleared) => self.on_repair_key_saved(cleared),
            Update::RepairModelDownloaded(path, result, model_status) => {
                self.on_repair_model_downloaded(path, result, model_status)
            }
            Update::RepairModelRemoved(path, result, model_status) => {
                self.on_repair_model_removed(path, result, model_status)
            }
            Update::Attachments(root, id, entries, notice) => {
                self.attachment_result(&root, id, entries, notice)
            }
            Update::Notice(m, level) => self.set_status(m, level),
        }
    }

    fn load_cover(&mut self) {
        self.cover_natural_size = [380.0, 560.0];
        self.cover_bytes = None;
        self.cover_full = None;
        let Some((book_id, path)) = self
            .library
            .as_ref()
            .zip(self.book())
            .and_then(|(lib, book)| Some((book.id, book_cover_candidate(&lib.root, book)?)))
        else {
            self.cover = None;
            self.cover_lightbox = false;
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
                let bytes = std::fs::read(&path).ok().map(std::sync::Arc::<[u8]>::from);
                let dims = bytes
                    .as_deref()
                    .and_then(bindery_formats::cover::oriented_dimensions)
                    .filter(|&(w, h)| w > 0 && h > 0);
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
        {
            ed.confirm_discard = true;
            return false;
        }
        true
    }

    pub(crate) fn close_devices(&mut self) {
        self.devices.visible = false;
        self.devices.clear_conversion();
        self.devices.dismiss_inline_state();
    }

    pub(crate) fn has_open_popup_menu(&self) -> bool {
        self.popup_menu
            .as_ref()
            .is_some_and(rune::PopupMenuRequest::is_open)
    }

    pub(crate) fn leave_transient_screens(&mut self) {
        self.full_text = None;
        if self.annotations.take().is_some_and(|a| a.dirty) {
            self.pending_refresh = true;
        }
        self.attachments = None;
        self.finish_duplicate_review();
        self.editor = None;
        self.close_cover_lightbox();
        self.category_meta_dialog = None;
        if self.popup_menu.take().is_some_and(|req| req.is_open()) {
            self.pending_popup_dismiss = true;
        }
        self.convert_target_combo.close();
        self.bulk_convert_combo.close();
        self.sort_select.close();
    }

    fn sync_table_columns(&mut self) {
        for col in [
            "series",
            "rating",
            "format",
            "pubdate",
            "date",
            "publisher",
            "tags",
            "pages",
            "size",
        ] {
            self.book_table
                .set_column_hidden(col, !self.list_columns.contains(col));
        }
        if let Some(lib) = &self.library {
            for c in &lib.custom_columns {
                self.book_table
                    .set_column_hidden(c.key.as_str(), !self.list_columns.contains(&c.key));
            }
        }
    }

    pub(crate) fn toggle_list_column(&mut self, key: &str) {
        if !self.list_columns.remove(key) {
            self.list_columns.insert(key.to_owned());
        }
        self.sync_table_columns();
    }

    pub(crate) fn toggle_details_pane(&mut self) {
        self.details_visible = !self.details_visible;
        if !self.details_visible {
            self.convert_target_combo.close();
            self.confirming_removal = false;
            self.format_change = None;
            if let Some(a) = &mut self.attachments {
                a.confirm = false;
            }
        }
    }

    pub(crate) fn set_selected_books(&mut self, ids: impl IntoIterator<Item = i64>) {
        self.selected_books.clear();
        self.selected_book_order.clear();
        for id in ids {
            if self.selected_books.insert(id) {
                self.selected_book_order.push(id);
            }
        }
    }

    fn selected_book_ids(&self) -> Vec<i64> {
        let mut ordered = Vec::with_capacity(self.selected_books.len());
        let mut seen = BTreeSet::new();
        for &id in &self.selected_book_order {
            if self.selected_books.contains(&id) && seen.insert(id) {
                ordered.push(id);
            }
        }
        for &id in &self.selected_books {
            if seen.insert(id) {
                ordered.push(id);
            }
        }
        ordered
    }

    pub(crate) fn any_selected_book_has_formats(&self) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        lib.books
            .iter()
            .any(|b| self.selected_books.contains(&b.id) && !b.formats.is_empty())
    }

    pub(crate) fn any_selected_book_convertible(&self) -> bool {
        let Some(lib) = &self.library else {
            return false;
        };
        lib.books.iter().any(|b| {
            self.selected_books.contains(&b.id)
                && b.formats.iter().any(|f| format_is_convertible(&f.name))
        })
    }

    fn toggle_bulk_panel(&mut self, panel: BulkPanel) {
        if panel == BulkPanel::Convert && !self.any_selected_book_convertible() {
            self.bulk_panel = None;
            self.bulk_convert_combo.close();
            return;
        }
        self.bulk_panel = (self.bulk_panel != Some(panel)).then_some(panel);
        if self.bulk_panel != Some(BulkPanel::Convert) {
            self.bulk_convert_combo.close();
        }
    }

    pub(crate) fn toggle_book_checked(&mut self, id: i64) {
        if self.selected_books.remove(&id) {
            self.selected_book_order.retain(|&x| x != id);
        } else {
            self.selected_books.insert(id);
            if !self.selected_book_order.contains(&id) {
                self.selected_book_order.push(id);
            }
        }
        self.last_checked = Some(id);
        self.bulk_panel = None;
        self.bulk_convert_combo.close();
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
            if i0 <= i1 {
                for &idx in &self.matches[i0..=i1] {
                    let id = lib.books[idx].id;
                    if self.selected_books.insert(id) {
                        self.selected_book_order.push(id);
                    }
                }
            } else {
                for &idx in self.matches[i1..=i0].iter().rev() {
                    let id = lib.books[idx].id;
                    if self.selected_books.insert(id) {
                        self.selected_book_order.push(id);
                    }
                }
            }
        } else if self.selected_books.insert(target_id) {
            self.selected_book_order.push(target_id);
        }
        self.last_checked = Some(target_id);
        self.bulk_panel = None;
        self.bulk_convert_combo.close();
    }

    pub(crate) fn select_all_matching(&mut self) {
        let Some(lib) = &self.library else { return };
        let ids: Vec<i64> = self.matches.iter().map(|&i| lib.books[i].id).collect();
        self.set_selected_books(ids);
        if self.selected_books.is_empty() {
            self.clear_selection();
        } else if self.bulk_panel != Some(BulkPanel::Convert)
            || !self.any_selected_book_convertible()
        {
            self.bulk_panel = None;
            self.bulk_convert_combo.close();
        }
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selected_books.clear();
        self.selected_book_order.clear();
        self.last_checked = None;
        self.bulk_panel = None;
        self.bulk_convert_combo.close();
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
        if let Some(first) = self
            .selected_book_order
            .iter()
            .copied()
            .find(|id| self.selected_books.contains(id))
        {
            return Some(first);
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

    pub(crate) fn merge_selected_books(&mut self, mode: bindery_catalogue::bulk::MergeMode) {
        if self.busy {
            return;
        }
        let (Some(root), Some(target_id)) = (self.root(), self.merge_target_id()) else {
            return;
        };
        let sources: Vec<i64> = self
            .selected_book_ids()
            .into_iter()
            .filter(|&id| id != target_id)
            .collect();
        if sources.is_empty() {
            return;
        }
        self.clear_selection();
        self.run("Merging books…", move || {
            let rep =
                bindery_catalogue::bulk::merge_books_with_mode(&root, target_id, &sources, mode)
                    .map_err(|e| e.to_string())?;
            let msg = match mode {
                bindery_catalogue::bulk::MergeMode::DeleteOthers => format!(
                    "Merged {} ({} added, {} moved to library trash).",
                    theme::plural(rep.merged_books, "book", "books"),
                    theme::plural(rep.added_formats, "format", "formats"),
                    theme::plural(rep.removed_books, "book", "books")
                ),
                bindery_catalogue::bulk::MergeMode::KeepOthers => format!(
                    "Merged {} ({} added; original books kept).",
                    theme::plural(rep.merged_books, "book", "books"),
                    theme::plural(rep.added_formats, "format", "formats")
                ),
                bindery_catalogue::bulk::MergeMode::OnlyFormatsDeleteOthers => format!(
                    "Merged formats from {} ({} added, {} moved to library trash).",
                    theme::plural(rep.merged_books, "book", "books"),
                    theme::plural(rep.added_formats, "format", "formats"),
                    theme::plural(rep.removed_books, "book", "books")
                ),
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
        if self.cover_full.is_none()
            && let (Some(bytes), Some(cache)) = (&self.cover_bytes, &self.images)
        {
            self.cover_full = Some(cache.load(bytes.clone()));
        }
        self.cover_lightbox = true;
    }

    pub(crate) fn close_cover_lightbox(&mut self) {
        self.cover_lightbox = false;
        self.cover_full = None;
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
        if let Some(pages) = catalogue::book_pages(book) {
            lines.push(format!("Pages: {pages}"));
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
            self.selected_book_ids()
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
                format!("{name} — Bindery")
            }
            None => "Bindery".into(),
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
        if self.popup_menu.as_ref().is_some_and(|req| !req.is_open()) {
            self.popup_menu = None;
        }
        if std::mem::take(&mut self.pending_popup_dismiss) {
            tx.resolve_popup_menu(None);
        }
        if let Some(book_id) = self.pending_view_book.take()
            && self.selected == Some(book_id)
        {
            self.view_book(tx);
        }
        self.save_ui_state_if_changed();
    }

    pub(crate) fn embed_metadata_for(&mut self, ids: Vec<i64>) {
        let Some(root) = self.root() else { return };
        if ids.is_empty() {
            return;
        }
        self.run("Updating metadata inside book files…", move || {
            let rep =
                bindery_catalogue::bulk::embed_metadata(&root, &ids).map_err(|e| e.to_string())?;
            let (msg, level) = if rep.errors.is_empty() {
                let msg = if rep.skipped_formats == 0 {
                    format!(
                        "Updated metadata inside {}.",
                        theme::plural(rep.updated_formats, "format", "formats")
                    )
                } else {
                    format!(
                        "Updated metadata inside {} ({} unsupported).",
                        theme::plural(rep.updated_formats, "format", "formats"),
                        rep.skipped_formats
                    )
                };
                let level = if rep.updated_formats == 0 {
                    theme::StatusLevel::Info
                } else {
                    theme::StatusLevel::Success
                };
                (msg, level)
            } else {
                (
                    format!(
                        "Updated metadata inside {} with {}: {}",
                        theme::plural(rep.updated_formats, "format", "formats"),
                        theme::plural(rep.errors.len(), "error", "errors"),
                        rep.errors.join("; ")
                    ),
                    theme::StatusLevel::Error,
                )
            };
            Ok(Update::Catalogue(Library::open(&root)?, msg, level))
        });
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
            if s.busy || s.root().as_deref() != Some(src_root.as_path()) {
                return;
            }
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

    pub(crate) fn all_categories(&self) -> &bindery_catalogue::library::Categories {
        &self.all_categories
    }

    pub(crate) fn completion_values(&self, field: &str) -> Vec<String> {
        crate::metadata::categories_completion_values(self.all_categories(), field)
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

    pub(crate) fn scoped_extra_categories(&self) -> &catalogue::ExtraCategories {
        if let (Some(vl), Some((cached_vl, cats))) =
            (&self.active_virtual_library, &self.scoped_extra_categories)
            && vl == cached_vl
        {
            return cats;
        }
        &self.all_extra_categories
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
        self.job.request((), move |()| {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)) {
                Ok(res) => res,
                Err(_) => Err("Background task failed unexpectedly.".into()),
            }
        });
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
                    format!(
                        "Library opened, but Bindery couldn’t save it to your recent list ({e})."
                    ),
                    theme::StatusLevel::Error,
                ),
            };
            Ok(Update::Catalogue(lib, message, level))
        });
    }

    fn choose_books(tx: &mut Tx) {
        tx.open_files(
            dialog("Add books to the library"),
            |s: &mut State, result, _| {
                if s.busy {
                    return;
                }
                if let Some(files) = s.picked(result) {
                    s.import(files);
                }
            },
        );
    }

    fn choose_book_folder(tx: &mut Tx) {
        tx.open_folder(
            dialog("Choose a folder of books to import"),
            |s: &mut State, result, _| {
                if s.busy {
                    return;
                }
                if let Some(dir) = s.picked(result) {
                    s.import(vec![dir]);
                }
            },
        );
    }

    fn open(tx: &mut Tx, create: bool) {
        let title = if create {
            "Choose an empty folder for the new library"
        } else {
            "Open a library"
        };
        tx.open_folder(dialog(title), move |s: &mut State, answer, _| {
            if s.busy {
                return;
            }
            if let Some(path) = s.picked(answer) {
                s.open_library_path(path, create);
            }
        });
    }

    fn refresh(&mut self) {
        self.refresh_with_notice(false);
    }

    fn refresh_explicit(&mut self) {
        self.refresh_with_notice(true);
    }

    fn refresh_with_notice(&mut self, notify: bool) {
        if let Some(path) = self.root() {
            self.run("Refreshing library…", move || {
                let (msg, level) = if notify {
                    ("Library refreshed.".into(), theme::StatusLevel::Success)
                } else {
                    (String::new(), theme::StatusLevel::Info)
                };
                Ok(Update::Catalogue(Library::open(&path)?, msg, level))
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
                if state.busy
                    || state.root().as_deref() != Some(root.as_path())
                    || state.selected != Some(id)
                {
                    return;
                }
                if let Some(path) = state.picked(answer) {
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
                if s.busy || s.root().as_deref() != Some(root.as_path()) {
                    return;
                }
                if let Some(out) = s.picked(answer) {
                    s.run("Exporting book…", move || {
                        let options = bindery_catalogue::export::Options::desktop();
                        options
                            .save_book(&root, &book, &out)
                            .map_err(|e| e.to_string())?;
                        Ok(Update::Notice(
                            format!("Exported “{}” to {}.", book.title, out.display()),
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
            if s.busy || s.root().as_deref() != Some(root.as_path()) {
                return;
            }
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
        if self.busy || self.bulk_panel != Some(BulkPanel::Remove) {
            return;
        }
        let Some(lib) = &self.library else { return };
        let root = lib.root.clone();
        let targets: Vec<(i64, String)> = lib
            .books
            .iter()
            .filter(|b| self.selected_books.contains(&b.id))
            .map(|b| (b.id, b.title.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        self.clear_selection();
        self.run("Removing selected books…", move || {
            let mut removed = 0usize;
            let mut errors = Vec::new();
            for (id, title) in targets {
                match bindery_catalogue::remove(&root, id) {
                    Ok(()) => removed += 1,
                    Err(e) => errors.push(format!("{}: {e}", book_error_label(id, &title))),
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
                        "Moved {} to library trash ({}: {}).",
                        theme::plural(removed, "book", "books"),
                        theme::plural(errors.len(), "error", "errors"),
                        errors.join("; ")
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
                if s.busy || s.root().as_deref() != Some(root.as_path()) {
                    return;
                }
                if let Some(out) = s.picked(answer) {
                    s.run("Exporting selected books…", move || {
                        let options = bindery_catalogue::export::Options::desktop();
                        let report = options.save_books(&root, &books, &out);
                        let mut message = format!(
                            "Exported {} to {}.",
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
        if self.busy {
            return;
        }
        let Some(lib) = &self.library else { return };
        let root = lib.root.clone();
        let candidates: Vec<Book> = lib
            .books
            .iter()
            .filter(|b| self.selected_books.contains(&b.id))
            .cloned()
            .collect();
        self.bulk_panel = None;
        self.bulk_convert_combo.close();
        if candidates.is_empty() {
            self.set_error("None of the selected books have a convertible format.");
            return;
        }
        self.run("Converting selected books…", move || {
            let order = bindery_catalogue::preferences::input_format_order();
            let mut jobs: Vec<(i64, String, PathBuf, bool)> = Vec::new();
            let mut errors = Vec::new();
            for b in &candidates {
                let convertible = convertible_formats_in_order(&b.formats, &order);
                if convertible.is_empty() {
                    continue;
                }
                let already_has = b.formats.iter().any(|f| f.name.eq_ignore_ascii_case(ext));
                let mut resolved = None;
                let mut first_err = None;
                for fmt in convertible {
                    match b.file(&root, fmt) {
                        Ok(path) => {
                            resolved = Some(path);
                            break;
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e.to_string());
                            }
                        }
                    }
                }
                if let Some(src) = resolved {
                    jobs.push((b.id, b.title.clone(), src, already_has));
                } else if let Some(err) = first_err {
                    errors.push(format!("{}: {err}", book_error_label(b.id, &b.title)));
                }
            }
            if jobs.is_empty() {
                if !errors.is_empty() {
                    return Err(format!(
                        "Could not convert selected books ({}: {}).",
                        theme::plural(errors.len(), "error", "errors"),
                        errors.join("; ")
                    ));
                }
                return Err("None of the selected books have a convertible format.".into());
            }
            let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let mut converted = 0usize;
            for (id, title, src, replace) in jobs {
                let out = temp.path().join(format!("book-{id}.{ext}"));
                match bindery_catalogue::conversion::convert(&root, id, &src, &out).and_then(|()| {
                    bindery_catalogue::attach_format_archived(&root, id, &out, replace)
                }) {
                    Ok(()) => converted += 1,
                    Err(e) => errors.push(format!("{}: {e}", book_error_label(id, &title))),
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

    fn request_conversion_replace(&mut self, ext: &'static str) {
        if self.busy {
            return;
        }
        let (Some(root), Some(id), Some(source)) =
            (self.root(), self.selected, self.selected_path())
        else {
            return;
        };
        self.conversion_visible = false;
        self.convert_target_combo.close();
        self.format_change = Some(attachments::FormatChange::ConvertReplace {
            root,
            id,
            ext,
            source,
        });
    }

    fn attach_conversion(&mut self, ext: &'static str) {
        if self.busy {
            return;
        }
        let (Some(root), Some(id), Some(source)) =
            (self.root(), self.selected, self.selected_path())
        else {
            return;
        };
        self.conversion_visible = false;
        self.convert_target_combo.close();
        self.run("Converting for the library…", move || {
            let msg = convert_and_attach_format(&root, id, &source, ext, false)?;
            Ok(Update::Catalogue(
                Library::open(&root)?,
                msg,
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
            ..dialog("Save converted book (choose format by file extension)")
        };
        tx.save_file(options, move |s: &mut State, answer, _| {
            if s.busy || s.root().as_deref() != Some(root.as_path()) {
                return;
            }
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

pub(crate) fn convert_and_attach_format(
    root: &Path,
    id: i64,
    source: &Path,
    ext: &str,
    replace: bool,
) -> Result<String> {
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let out = temp.path().join(format!("book.{ext}"));
    bindery_catalogue::conversion::convert(root, id, source, &out).map_err(|e| e.to_string())?;
    bindery_catalogue::attach_format_archived(root, id, &out, replace)
        .map_err(|e| e.to_string())?;
    let verb = if replace { "Updated" } else { "Added" };
    Ok(format!("{verb} {} for this book.", ext.to_uppercase()))
}

pub(crate) fn dialog(title: &str) -> FileDialogOptions {
    FileDialogOptions {
        title: title.into(),
        ..Default::default()
    }
}

fn main() {
    if let Some(exit) = parse_cli_exit(std::env::args_os().skip(1)) {
        match exit {
            CliExit::Help => {
                println!(
                    "{APP_NAME} {}\n\nUsage: bindery [OPTIONS] [FILES...]\n\nOptions:\n  --library, --with-library <PATH>  Open the specified library\n  -h, --help                        Print help and exit\n  --version                         Print version and exit",
                    env!("CARGO_PKG_VERSION")
                );
            }
            CliExit::Version => {
                println!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"));
            }
        }
        return;
    }
    rune::set_app_id(APP_ID);
    let _ = rune::set_app_icon(APP_ICON_PNG);
    let spec = AppSpec {
        min_size: Some((780.0, 520.0)),
        setup: Some(|s: &mut State, w| {
            s.devices.waker = Some(w.clone());
            s.job.set_waker(w.clone());
            s.init_device_connections();
            s.cover_loader.set_waker(w.clone());
            s.grid_cover_loader.set_waker(w.clone());
            s.repair_cover_loader.set_waker(w.clone());
            s.trash_loader.set_waker(w.clone());
            s.prefs_loader.set_waker(w.clone());
            s.page_scan_loader.set_waker(w.clone());
            s.page_scan_enabled = true;
            s.images = Some(rune::ImageCache::new(w));
            s.load_cover();
            s.refresh_grid_covers();
            s.schedule_page_scan();
        }),
        poll: Some(|s: &mut State, now, tx| {
            let zoom_changed = s.cover_lightbox && s.cover_zoom.poll(now, tx);
            let copy_changed = s.devices.wireless_copy.poll(now)
                | s.editor
                    .as_mut()
                    .is_some_and(|e| e.copy_cover_state.poll(now));
            let wireless_changed = s.poll_devices();
            let job_changed = s.poll_job(tx);
            let bg_changed = s.poll_background_loads();
            let repair_changed = s.poll_repair_progress();
            s.sync_window(tx);
            zoom_changed
                || copy_changed
                || wireless_changed
                || job_changed
                || bg_changed
                || repair_changed
        }),
        ..AppSpec::new(APP_NAME, (1180.0, 760.0), State::init, ui::view)
    };
    let mut app = rune::App::new(spec)
        .app_menu_title(APP_NAME)
        .titlebar(rune::Titlebar::new(56.0))
        .on_popup_menu(|s: &mut State, req, _| {
            s.popup_menu = Some(req);
        })
        .on_open_url(|s: &mut State, url, _| {
            s.handle_calibre_url(url);
        })
        .on_open_files(|s: &mut State, files, _| {
            s.handle_open_files(files);
        })
        .on_close_request(|s: &mut State, _| {
            if !s.can_leave_editor() {
                return rune::CloseResponse::Defer;
            }
            s.save_ui_state_if_changed();
            rune::CloseResponse::Close
        });
    #[cfg(target_os = "macos")]
    {
        app = app.menu_item(rune::MenuItem::about(
            format!("About {APP_NAME}"),
            |_, _| {
                let _ = rune::AboutPanel::new()
                    .name(APP_NAME)
                    .version(env!("CARGO_PKG_VERSION"))
                    .copyright("Licensed under GPL-3.0-only")
                    .icon(APP_ICON_PNG)
                    .show();
            },
        ));
    }
    for item in native_menu_items() {
        app = app.menu_item(item);
    }
    app.run();
}

fn is_importable_extension(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("kfx-zip")
        || bindery_formats::INPUT_FORMATS
            .iter()
            .any(|i| i.eq_ignore_ascii_case(ext))
}

pub(crate) fn collect_folder_books(
    dir: &Path,
    canonical_root: &Path,
    errors: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut visited = std::collections::HashSet::new();
    let mut files = Vec::new();
    let mut stack = vec![dir.to_owned()];
    let before = errors.len();
    while let Some(current) = stack.pop() {
        let canonical = match current.canonicalize() {
            Ok(path) => path,
            Err(e) => {
                errors.push(format!("Could not open folder {}: {e}", current.display()));
                continue;
            }
        };
        if canonical.starts_with(canonical_root) {
            if current == dir {
                errors.push(format!(
                    "{} is inside the active library. Choose another folder.",
                    dir.display()
                ));
            }
            continue;
        }
        if !visited.insert(canonical) {
            continue;
        }
        let entries = match std::fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(e) => {
                errors.push(format!("Could not read folder {}: {e}", current.display()));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    errors.push(format!(
                        "Could not read an entry in {}: {e}",
                        current.display()
                    ));
                    continue;
                }
            };
            let path = entry.path();
            // `file_type()` avoids a separate stat per entry and treats both Unix symlinks and
            // Windows symlinks/junctions as symlinks without skipping cloud placeholder folders.
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(e) => {
                    errors.push(format!("Could not inspect {}: {e}", path.display()));
                    continue;
                }
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                stack.push(path);
            } else if ft.is_file()
                && let Some(ext) = path.extension().and_then(|e| e.to_str())
                && is_importable_extension(ext)
                && !bindery_catalogue::file_manager_metadata(&entry.file_name())
            {
                files.push(path);
            }
        }
    }
    if files.is_empty() && errors.len() == before {
        errors.push(format!(
            "No supported ebook files found in {}.",
            dir.display()
        ));
    }
    files.sort();
    files
}

pub(crate) fn format_is_convertible(name: &str) -> bool {
    bindery_formats::INPUT_FORMATS
        .iter()
        .any(|ext| ext.eq_ignore_ascii_case(name))
}

fn convertible_formats_in_order<'a>(
    formats: &'a [bindery_catalogue::library::Format],
    order: &[String],
) -> Vec<&'a bindery_catalogue::library::Format> {
    let mut convertible: Vec<&bindery_catalogue::library::Format> = formats
        .iter()
        .filter(|f| format_is_convertible(&f.name))
        .collect();
    convertible.sort_by_key(|f| {
        (
            order
                .iter()
                .position(|p| p.eq_ignore_ascii_case(&f.name))
                .unwrap_or(usize::MAX),
            f.name.to_ascii_lowercase(),
        )
    });
    convertible
}
