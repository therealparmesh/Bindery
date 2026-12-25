use super::{State, Tab, Update};
use crate::{
    theme::Palette,
    ui::{
        BadgeTone, badge, button, danger_button, filled_button, heading, muted, section,
        segmented_control, tonal_button,
    },
};
use bindery_repair::{
    Mode, Preview,
    decision::{self, ModelStatus},
};
use rune::{El, Image, SurfaceFit, TextEdit, col, el, row};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

pub(super) struct Settings {
    configured: bool,
    key: TextEdit,
    model_status: ModelStatus,
    model_cancel: Option<Arc<AtomicBool>>,
    model_progress: Option<(Arc<AtomicU64>, u64)>,
}

fn bytes_to_mb(bytes: u64) -> u64 {
    bytes.saturating_add(500_000) / 1_000_000
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum RepairScope {
    #[default]
    Selected,
    Checked,
    Matching,
}

pub(super) struct RepairTools {
    pub(super) settings: Option<Settings>,
    scope: RepairScope,
    mode: Mode,
    model_installed: bool,
    use_local_model: bool,
    previews: Vec<Preview>,
    excluded: BTreeSet<i64>,
    page: usize,
    artwork: Option<(Option<Image>, Image)>,
    cover_loading: bool,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<(Arc<AtomicUsize>, usize)>,
}
impl Default for RepairTools {
    fn default() -> Self {
        Self {
            settings: None,
            scope: RepairScope::Selected,
            mode: Mode::Merge,
            model_installed: false,
            use_local_model: false,
            previews: vec![],
            excluded: BTreeSet::new(),
            page: 0,
            artwork: None,
            cover_loading: false,
            cancel: None,
            progress: None,
        }
    }
}
impl RepairTools {
    pub(super) fn cancel_model_download(&self) -> bool {
        if let Some(token) = self
            .settings
            .as_ref()
            .and_then(|st| st.model_cancel.as_ref())
        {
            token.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
    pub(super) fn cancel_lookup(&self) -> bool {
        if let Some(token) = self.cancel.as_ref() {
            token.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
    pub(super) fn close_settings(&mut self) {
        if let Some(st) = self.settings.take()
            && let Some(t) = st.model_cancel
        {
            t.store(true, Ordering::Relaxed);
        }
    }
    fn sync_model_status(&mut self, status: ModelStatus) {
        let installed = matches!(status, ModelStatus::Installed { .. });
        if installed && !self.model_installed {
            self.use_local_model = true;
        } else if !installed {
            self.use_local_model = false;
        }
        self.model_installed = installed;
    }
    pub(super) fn reset(&mut self, has_checked: bool) {
        if let Some(t) = self.cancel.take() {
            t.store(true, Ordering::Relaxed);
        }
        self.close_settings();
        *self = Default::default();
        if has_checked {
            self.scope = RepairScope::Checked;
        }
        self.sync_model_status(decision::model_status());
    }
    fn effective_scope(&self, has_checked: bool) -> RepairScope {
        if self.scope == RepairScope::Checked && !has_checked {
            RepairScope::Selected
        } else {
            self.scope
        }
    }
    pub(crate) fn set_current_cover(&mut self, book_id: i64, image: Option<Image>) -> bool {
        if self.previews.get(self.page).map(|p| p.id) == Some(book_id)
            && let Some((current, _)) = self.artwork.as_mut()
        {
            *current = image;
            self.cover_loading = false;
            return true;
        }
        false
    }
}
impl State {
    pub(crate) fn reset_repair(&mut self) {
        let has_checked = !self.selected_books.is_empty();
        self.repair_cover_loader.cancel();
        self.tools.repair.reset(has_checked);
    }
    fn open_repair_settings(&mut self) {
        self.run("Loading repair settings…", || {
            let configured = bindery_providers::repair::google_key_configured()?;
            let model_status = decision::model_status();
            Ok(Update::RepairSettingsLoaded(configured, model_status))
        });
    }
    pub(crate) fn on_repair_settings_loaded(
        &mut self,
        configured: bool,
        model_status: ModelStatus,
    ) {
        self.tools.repair.sync_model_status(model_status);
        self.tools.repair.settings = Some(Settings {
            configured,
            key: TextEdit::new("").secure(),
            model_status,
            model_cancel: None,
            model_progress: None,
        });
        self.clear_message();
    }
    fn save_repair_key(&mut self, clear: bool) {
        let Some(settings) = &self.tools.repair.settings else {
            return;
        };
        let key = if clear {
            String::new()
        } else {
            settings.key.text.trim().to_owned()
        };
        if !clear && key.is_empty() {
            return;
        }
        let label = if clear {
            "Clearing Google Books API key…"
        } else {
            "Saving Google Books API key…"
        };
        self.run(label, move || {
            bindery_providers::repair::set_google_key(&key)?;
            Ok(Update::RepairKeySaved(clear))
        });
    }
    pub(crate) fn on_repair_key_saved(&mut self, cleared: bool) {
        self.tools.repair.close_settings();
        if cleared {
            self.set_info("Google Books API key cleared.");
        } else {
            self.set_success("Google Books API key saved.");
        }
    }
    fn download_repair_model(&mut self) {
        if self.busy {
            return;
        }
        let Some(path) = self.root() else {
            return;
        };
        let Some(settings) = self.tools.repair.settings.as_mut() else {
            return;
        };
        let token = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicU64::new(0));
        let total = decision::MODEL_TOTAL_BYTES;
        let waker = self.devices.waker.clone();
        settings.model_cancel = Some(token.clone());
        settings.model_progress = Some((done.clone(), total));
        self.run("Downloading local decision model…", move || {
            let mut last_mb: Option<u64> = None;
            let result = decision::download_model(&token, move |bytes_done, _| {
                done.store(bytes_done, Ordering::Relaxed);
                let mb = bytes_to_mb(bytes_done);
                if last_mb != Some(mb) {
                    last_mb = Some(mb);
                    if let Some(w) = &waker {
                        w();
                    }
                }
            });
            let model_status = decision::model_status();
            Ok(Update::RepairModelDownloaded(path, result, model_status))
        });
    }
    pub(crate) fn on_repair_model_downloaded(
        &mut self,
        path: PathBuf,
        result: crate::Result<()>,
        model_status: ModelStatus,
    ) {
        let token = self
            .tools
            .repair
            .settings
            .as_mut()
            .and_then(|st| st.model_cancel.take());
        if let Some(st) = self.tools.repair.settings.as_mut() {
            st.model_progress = None;
            st.model_status = model_status;
        }
        self.tools.repair.sync_model_status(model_status);
        if self.root() != Some(path) {
            return;
        }
        if !self.tools_visible || self.tools.tab != Tab::Repair {
            return;
        }
        let cancelled = token.is_none_or(|t| t.load(Ordering::Relaxed));
        match result {
            Ok(()) if matches!(model_status, ModelStatus::Installed { .. }) => {
                self.set_success("Local decision model installed.");
            }
            _ if cancelled => {
                self.set_info("Model download canceled.");
            }
            Ok(()) => self.set_success("Local decision model installed."),
            Err(e) => self.set_error(e),
        }
    }
    fn remove_repair_model(&mut self) {
        if self.busy {
            return;
        }
        let Some(path) = self.root() else {
            return;
        };
        if self.tools.repair.settings.is_none() {
            return;
        }
        self.run("Removing local decision model…", move || {
            let result = decision::remove_model();
            let model_status = decision::model_status();
            Ok(Update::RepairModelRemoved(path, result, model_status))
        });
    }
    pub(crate) fn on_repair_model_removed(
        &mut self,
        path: PathBuf,
        result: crate::Result<()>,
        model_status: ModelStatus,
    ) {
        let prev_bytes = self
            .tools
            .repair
            .settings
            .as_ref()
            .map(|st| match st.model_status {
                ModelStatus::Installed { bytes } => bytes,
                ModelStatus::NotInstalled => 0,
            })
            .unwrap_or(0);
        if let Some(st) = self.tools.repair.settings.as_mut() {
            st.model_cancel = None;
            st.model_progress = None;
            st.model_status = model_status;
        }
        self.tools.repair.sync_model_status(model_status);
        if self.root() != Some(path) {
            return;
        }
        if !self.tools_visible || self.tools.tab != Tab::Repair {
            return;
        }
        match result {
            Ok(()) if prev_bytes > 0 => self.set_info(format!(
                "Local decision model removed (~{} MB cached files deleted).",
                bytes_to_mb(prev_bytes)
            )),
            Ok(()) => self.set_info("Local decision model removed."),
            Err(e) => self.set_error(e),
        }
    }
    fn preview_repair(&mut self) {
        if self.busy {
            return;
        }
        let (Some(path), Some(library)) = (self.root(), &self.library) else {
            return;
        };
        let pane = &mut self.tools.repair;
        let mode = pane.mode;
        let use_local_model = pane.use_local_model && pane.model_installed;
        let effective_scope = pane.effective_scope(!self.selected_books.is_empty());
        let ids: Vec<i64> = match effective_scope {
            RepairScope::Matching => self.matches.iter().map(|&i| library.books[i].id).collect(),
            RepairScope::Checked => library
                .books
                .iter()
                .filter(|b| self.selected_books.contains(&b.id))
                .map(|b| b.id)
                .collect(),
            RepairScope::Selected => self.selected.into_iter().collect(),
        };
        if ids.is_empty() {
            self.set_error("No books match the selected repair scope.");
            return;
        }
        let token = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicUsize::new(0));
        let total = ids.len();
        let waker = self.devices.waker.clone();
        self.repair_cover_loader.cancel();
        pane.cancel = Some(token.clone());
        pane.progress = Some((done.clone(), total));
        pane.previews.clear();
        pane.excluded.clear();
        pane.artwork = None;
        pane.page = 0;
        let label = format!(
            "Looking up ebook editions for {}…",
            crate::theme::plural(total, "book", "books")
        );
        self.run(&label, move || {
            Ok(Update::Repair(
                path.clone(),
                bindery_repair::preview_progress_with_model(
                    &path,
                    &ids,
                    mode,
                    use_local_model,
                    &token,
                    move |n, _| {
                        done.store(n, Ordering::Relaxed);
                        if let Some(w) = &waker {
                            w();
                        }
                    },
                ),
            ))
        });
    }
    pub(crate) fn received_repair(&mut self, path: PathBuf, result: crate::Result<Vec<Preview>>) {
        let token = self.tools.repair.cancel.take();
        self.tools.repair.progress = None;
        if self.root() != Some(path) {
            return;
        }
        if !self.tools_visible || self.tools.tab != Tab::Repair {
            self.clear_message();
            return;
        }
        let cancelled = token.is_none_or(|t| t.load(Ordering::Relaxed));
        if cancelled {
            self.set_info("Lookup canceled.");
            return;
        }
        match result {
            Ok(rows) => {
                self.set_info(format!(
                    "Reviewed {}.",
                    crate::theme::plural(rows.len(), "book", "books")
                ));
                self.tools.repair.previews = rows;
                self.tools.repair.excluded.clear();
                self.repair_page(0);
            }
            Err(e) => self.set_error(e),
        }
    }
    fn repair_page(&mut self, page: usize) {
        self.tools.repair.page = page;
        self.tools.repair.cover_loading = false;
        self.repair_cover_loader.cancel();
        let Some(preview) = self.tools.repair.previews.get(page) else {
            self.tools.repair.artwork = None;
            return;
        };
        let Some(proposed) = preview.replacement.as_ref() else {
            self.tools.repair.artwork = None;
            return;
        };
        let Some(cache) = self.images.as_ref() else {
            self.tools.repair.artwork = None;
            return;
        };
        let proposed_img = cache.load_scaled(proposed.clone(), 128., 2.);
        self.tools.repair.artwork = Some((None, proposed_img));
        let book_id = preview.id;
        if let Some(path) = self.library.as_ref().and_then(|library| {
            library
                .books
                .iter()
                .find(|b| b.id == book_id)
                .and_then(|b| crate::book_cover_candidate(&library.root, b))
        }) {
            self.tools.repair.cover_loading = true;
            self.repair_cover_loader
                .request((book_id, path), |(book_id, path)| {
                    let bytes = path
                        .is_file()
                        .then(|| std::fs::read(&path).ok())
                        .flatten()
                        .map(std::sync::Arc::<[u8]>::from);
                    crate::RepairCoverLoaded { book_id, bytes }
                });
        }
    }
    #[cfg(test)]
    pub(crate) fn test_preview_repair(&mut self) {
        self.preview_repair();
    }
    #[cfg(test)]
    pub(crate) fn test_set_repair_previews(&mut self, rows: Vec<Preview>) {
        self.tools.repair.previews = rows;
        self.repair_page(0);
    }
    #[cfg(test)]
    pub(crate) fn test_commit_repair(&mut self) {
        self.commit_repair();
    }
    fn commit_repair(&mut self) {
        if self.busy {
            return;
        }
        let Some(root) = self.root() else { return };
        let rows = std::mem::take(&mut self.tools.repair.previews);
        let excluded = std::mem::take(&mut self.tools.repair.excluded);
        let actionable = rows
            .iter()
            .filter(|p| p.actionable() && !excluded.contains(&p.id))
            .count();
        self.tools.repair.page = 0;
        self.tools.repair.artwork = None;
        self.tools.repair.cover_loading = false;
        self.repair_cover_loader.cancel();
        let label = format!(
            "Saving {}…",
            crate::theme::plural(actionable, "repair", "repairs")
        );
        self.run(&label, move || {
            let mut count = 0;
            let mut errors = vec![];
            for p in rows {
                if p.actionable() && !excluded.contains(&p.id) {
                    match p.apply(&root) {
                        Ok(true) => count += 1,
                        Ok(false) => {}
                        Err(e) => errors.push(format!("{}: {e}", p.title)),
                    }
                }
            }
            let (status, level) = if !errors.is_empty() {
                (
                    format!(
                        "Repaired {}; {} failed: {}",
                        crate::theme::plural(count, "book", "books"),
                        errors.len(),
                        errors.join("; ")
                    ),
                    crate::theme::StatusLevel::Error,
                )
            } else {
                let level = if count == 0 {
                    crate::theme::StatusLevel::Info
                } else {
                    crate::theme::StatusLevel::Success
                };
                (
                    format!("Repaired {}.", crate::theme::plural(count, "book", "books")),
                    level,
                )
            };
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                status,
                level,
            ))
        })
    }
}
fn progress_bar(key: &'static str, done: u64, total: u64, p: Palette) -> El {
    let ratio = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    let mut track = row()
        .key(key)
        .w_full()
        .h(8.)
        .radius(4.)
        .fill(p.surface_container_highest)
        .clip_x();
    if ratio > 0.0 {
        track = track.child(el().h_full().radius(4.).grow(ratio).fill(p.primary));
    }
    if ratio < 1.0 {
        track = track.child(el().h_full().grow(1.0 - ratio));
    }
    track
}

pub(super) fn view(s: &State, p: Palette) -> El {
    let pane = &s.tools.repair;
    let ready = !s.busy;
    if let Some(settings) = &pane.settings {
        let (google_badge, status) = if settings.configured {
            (
                badge("Saved", BadgeTone::Success, p),
                "Key saved. Enter a new key below to replace it.",
            )
        } else {
            (
                badge("Optional", BadgeTone::Neutral, p),
                "Optional. Helps avoid Google Books rate limits during large repairs.",
            )
        };
        let model_mb = match settings.model_status {
            ModelStatus::Installed { bytes } => bytes_to_mb(bytes),
            ModelStatus::NotInstalled => bytes_to_mb(decision::MODEL_TOTAL_BYTES),
        };
        let model_badge = if let Some(token) = &settings.model_cancel {
            if token.load(Ordering::Relaxed) {
                badge("Canceling…", BadgeTone::Neutral, p)
            } else {
                badge("Downloading", BadgeTone::Primary, p)
            }
        } else {
            match settings.model_status {
                ModelStatus::Installed { .. } => badge("Installed", BadgeTone::Success, p),
                ModelStatus::NotInstalled => badge("Not installed", BadgeTone::Neutral, p),
            }
        };
        let model_desc = if settings.model_cancel.is_none()
            && matches!(settings.model_status, ModelStatus::Installed { .. })
        {
            format!(
                "Active on-device for resolving conflicting store metadata and filtering promotional subtitles. Removing deletes the ~{model_mb} MB cached files."
            )
        } else {
            "Optional on-device model that resolves conflicting store metadata and filters promotional subtitles. Built-in rules are used when not installed.".to_owned()
        };
        let mut model_controls = col().w_full().gap(8.);
        if let Some(token) = &settings.model_cancel {
            let canceling = token.load(Ordering::Relaxed);
            let mut action_row = row()
                .gap(8.)
                .items_center()
                .flex_wrap()
                .child(danger_button(
                    "repair-model-cancel",
                    if canceling {
                        "Canceling…"
                    } else {
                        "Cancel download"
                    },
                    p,
                    !canceling,
                    false,
                    |s, _| {
                        if s.tools.repair.cancel_model_download() {
                            s.set_info("Canceling model download…");
                        }
                    },
                ));
            if let Some((done, total)) = &settings.model_progress {
                let done_bytes = done.load(Ordering::Relaxed).min(*total);
                let total_mb = bytes_to_mb(*total);
                let done_mb = bytes_to_mb(done_bytes).min(total_mb);
                model_controls = model_controls.child(progress_bar(
                    "repair-model-progress-bar",
                    done_bytes,
                    *total,
                    p,
                ));
                action_row =
                    action_row.child(muted(format!("Downloading… {done_mb} / {total_mb} MB"), p));
            }
            model_controls = model_controls.child(action_row);
        } else {
            let action = match settings.model_status {
                ModelStatus::NotInstalled => tonal_button(
                    "repair-model-download",
                    "Download model",
                    p,
                    ready,
                    |s, _| s.download_repair_model(),
                ),
                ModelStatus::Installed { .. } => danger_button(
                    "repair-model-remove",
                    "Remove model",
                    p,
                    ready,
                    false,
                    |s, _| s.remove_repair_model(),
                ),
            };
            model_controls =
                model_controls.child(row().gap(8.).items_center().flex_wrap().child(action));
        }
        let google_panel = crate::theme::inset_panel(p)
            .key("repair-google-section")
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(section("Google Books API key", p))
                    .child(el().grow(1.))
                    .child(google_badge),
            )
            .child(muted(status, p))
            .child(super::tool_field(
                "tools-google-api-key",
                "Google Books API key",
                &settings.key,
                ready,
                |s| {
                    if let Some(st) = s.tools.repair.settings.as_mut() {
                        &mut st.key
                    } else {
                        &mut s.scratch_edit
                    }
                },
                p,
            ))
            .child(
                row()
                    .gap(8.)
                    .flex_wrap()
                    .child(danger_button(
                        "repair-key-clear",
                        "Clear saved key",
                        p,
                        ready && settings.configured,
                        false,
                        |s, _| s.save_repair_key(true),
                    ))
                    .child(el().grow(1.))
                    .child(filled_button(
                        "repair-key-save",
                        "Save key",
                        p,
                        ready && !settings.key.text.trim().is_empty(),
                        |s, _| s.save_repair_key(false),
                    )),
            );
        let model_panel = crate::theme::inset_panel(p)
            .key("repair-model-section")
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(section("Local decision model", p))
                    .child(el().grow(1.))
                    .child(model_badge),
            )
            .child(
                crate::theme::title_sm(format!("{} (~{} MB)", decision::MODEL_LABEL, model_mb), p)
                    .wrap()
                    .min_w(0.),
            )
            .child(muted(model_desc, p))
            .child(model_controls);
        return crate::theme::page_card(p)
            .key("repair-settings-card")
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(heading("Repair settings", 18., p).grow(1.))
                    .child(button(
                        "repair-key-cancel",
                        "Back to repair",
                        p,
                        ready,
                        |s, _| s.tools.repair.close_settings(),
                    )),
            )
            .child(google_panel)
            .child(model_panel);
    }
    let outer = crate::theme::page_card(p).key("repair-card");
    let mut panel = col().w_full().gap(12.).shrink_by(0.).child(
        row()
            .w_full()
            .center_y()
            .gap(8.)
            .child(heading("Repair ebook metadata", 18., p).grow(1.))
            .child(button(
                "repair-close",
                "Back to maintenance",
                p,
                ready,
                |s, _| {
                    s.reset_repair();
                    s.tools.set_tab(Tab::Library);
                },
            )),
    );
    if pane.previews.is_empty() {
        let checked_count = s.selected_books.len();
        let effective_scope = pane.effective_scope(checked_count > 0);
        let scope_has_books = match effective_scope {
            RepairScope::Matching => s.library.is_some() && !s.matches.is_empty(),
            RepairScope::Checked => s
                .library
                .as_ref()
                .is_some_and(|lib| lib.books.iter().any(|b| s.selected_books.contains(&b.id))),
            RepairScope::Selected => s.book().is_some(),
        };
        let scope = match effective_scope {
            RepairScope::Matching if s.matches.is_empty() => {
                "No matching books in the current library view.".into()
            }
            RepairScope::Matching => format!(
                "Checking all {} in this library.",
                crate::theme::plural(s.matches.len(), "matching book", "matching books")
            ),
            RepairScope::Checked => format!(
                "Checking {}.",
                crate::theme::plural(checked_count, "selected book", "selected books")
            ),
            RepairScope::Selected => s
                .book()
                .map(|book| {
                    if checked_count > 0 {
                        format!("Current book: {}", book.title)
                    } else {
                        format!("Selected book: {}", book.title)
                    }
                })
                .unwrap_or_else(|| "Select a book in the library first.".into()),
        };
        let help = if pane.mode == Mode::Merge {
            "Merge updates book details while keeping your notes, ratings, and tags."
        } else {
            "Wipe and rebuild replaces verified book details and clears personal notes, ratings, and tags."
        };
        let checked_label = format!("Checked ({checked_count})");
        let (scope_options, scope_selected): (Vec<&str>, usize) = if checked_count > 0 {
            let idx = match effective_scope {
                RepairScope::Selected => 0,
                RepairScope::Checked => 1,
                RepairScope::Matching => 2,
            };
            (
                vec!["Current book", checked_label.as_str(), "Matching books"],
                idx,
            )
        } else {
            let idx = match effective_scope {
                RepairScope::Matching => 1,
                _ => 0,
            };
            (vec!["Selected book", "Matching books"], idx)
        };
        let has_checked_seg = checked_count > 0;
        let selection = row().w_full().child(crate::theme::segmented_control_scroll(
            "repair-scope",
            "Repair scope",
            &scope_options,
            scope_selected,
            p,
            ready,
            move |s, idx, _| {
                s.tools.repair.scope = match (has_checked_seg, idx) {
                    (_, 0) => RepairScope::Selected,
                    (true, 1) => RepairScope::Checked,
                    _ => RepairScope::Matching,
                };
            },
        ));
        let mode_selected = if pane.mode == Mode::Merge { 0 } else { 1 };
        let mode = row().child(segmented_control(
            "repair-mode",
            "Repair mode",
            &["Merge", "Wipe and rebuild"],
            mode_selected,
            p,
            ready,
            |s, idx, _| {
                s.tools.repair.mode = if idx == 0 { Mode::Merge } else { Mode::Wipe };
            },
        ));
        let resolver_selected = if pane.use_local_model && pane.model_installed {
            1
        } else {
            0
        };
        let resolver = row().child(segmented_control(
            "repair-resolver",
            "Conflict resolution",
            &["Deterministic rules", "Local model"],
            resolver_selected,
            p,
            ready && pane.model_installed,
            |s, idx, _| {
                s.tools.repair.use_local_model = idx == 1;
            },
        ));
        let resolver_help = if !pane.model_installed {
            "Using deterministic 4-store rules. Download the optional local model in Repair settings… to enable on-device tie-breaking."
        } else if pane.use_local_model {
            "Uses the local model (~408 MB) to resolve conflicting titles, publishers, and promotional subtitles; falls back to deterministic rules below 80% confidence."
        } else {
            "Uses deterministic 4-store per-field rules without loading the local model."
        };
        let mut setup = col()
            .key("repair-setup")
            .w_full()
            .gap(12.)
            .child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(section("Scope", p))
                    .child(selection)
                    .child(muted(scope, p).min_w(0.).wrap_anywhere()),
            )
            .child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(section("Mode", p))
                    .child(mode)
                    .child(muted(help, p)),
            )
            .child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(section("Conflict resolution", p))
                    .child(resolver)
                    .child(muted(resolver_help, p)),
            )
            .child(
                row()
                    .gap(8.)
                    .pt(4.)
                    .flex_wrap()
                    .child(filled_button(
                        "repair-preview",
                        "Preview repairs",
                        p,
                        ready && scope_has_books,
                        |s, _| s.preview_repair(),
                    ))
                    .child(tonal_button(
                        "repair-settings",
                        "Repair settings…",
                        p,
                        ready,
                        |s, _| s.open_repair_settings(),
                    )),
            );
        if let Some(token) = &pane.cancel {
            let canceling = token.load(Ordering::Relaxed);
            let mut progress_col = col().w_full().gap(8.);
            let mut progress_row = row()
                .gap(8.)
                .items_center()
                .flex_wrap()
                .child(danger_button(
                    "repair-stop",
                    if canceling {
                        "Canceling…"
                    } else {
                        "Cancel lookup"
                    },
                    p,
                    !canceling,
                    false,
                    |s, _| {
                        if s.tools.repair.cancel_lookup() {
                            s.set_info("Canceling lookup…");
                        }
                    },
                ));
            if let Some((done, total)) = &pane.progress {
                let n = done.load(Ordering::Relaxed).min(*total);
                if *total > 1 {
                    progress_col = progress_col.child(progress_bar(
                        "repair-lookup-progress-bar",
                        n as u64,
                        *total as u64,
                        p,
                    ));
                }
                progress_row = progress_row.child(muted(format!("Checked {n} of {total}…"), p));
            }
            setup = setup.child(progress_col.child(progress_row));
        }
        panel = panel.child(setup);
    } else {
        let page = pane.page.min(pane.previews.len() - 1);
        let preview = &pane.previews[page];
        let preview_id = preview.id;
        let is_excluded = pane.excluded.contains(&preview_id);
        let count = pane
            .previews
            .iter()
            .filter(|x| x.actionable() && !pane.excluded.contains(&x.id))
            .count();
        let apply_btn = if pane.mode == Mode::Wipe {
            danger_button(
                "repair-apply",
                &format!(
                    "Wipe and save {}",
                    crate::theme::plural(count, "repair", "repairs")
                ),
                p,
                ready && count > 0,
                true,
                |s, _| s.commit_repair(),
            )
        } else {
            filled_button(
                "repair-apply",
                &format!("Save {}", crate::theme::plural(count, "repair", "repairs")),
                p,
                ready && count > 0,
                |s, _| s.commit_repair(),
            )
        };
        let mut results = col().key("repair-results").w_full().gap(12.).child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    col()
                        .grow(1.)
                        .min_w(0.)
                        .gap(2.)
                        .child(
                            heading(&preview.title, 16., p)
                                .wrap()
                                .min_w(0.)
                                .wrap_anywhere(),
                        )
                        .child(muted(
                            format!("Book {} of {}", page + 1, pane.previews.len()),
                            p,
                        )),
                )
                .child(badge(
                    format!("{count} ready to update"),
                    if count > 0 {
                        BadgeTone::Primary
                    } else {
                        BadgeTone::Neutral
                    },
                    p,
                )),
        );
        if pane.mode == Mode::Wipe {
            results = results.child(
                rune_kit::Callout::danger()
                    .title("Wipe and rebuild")
                    .description(
                        "Saving replaces verified book details and clears personal notes, ratings, and tags.",
                    )
                    .description_color(p.on_error_container)
                    .wrap_anywhere()
                    .build(crate::theme::kit_ref(p))
                    .key("repair-wipe-warning")
                    .min_w(0.),
            );
        }
        let mut actions = row()
            .w_full()
            .gap(8.)
            .items_center()
            .flex_wrap()
            .child(button(
                "repair-previous",
                "Previous book",
                p,
                ready && page > 0,
                |s, _| s.repair_page(s.tools.repair.page.saturating_sub(1)),
            ))
            .child(button(
                "repair-next",
                "Next book",
                p,
                ready && page + 1 < pane.previews.len(),
                |s, _| s.repair_page(s.tools.repair.page + 1),
            ));
        if preview.actionable() {
            actions = actions.child(tonal_button(
                "repair-toggle-include",
                if is_excluded {
                    "Include this book"
                } else {
                    "Skip this book"
                },
                p,
                ready,
                move |s, _| {
                    if !s.tools.repair.excluded.remove(&preview_id) {
                        s.tools.repair.excluded.insert(preview_id);
                    }
                },
            ));
        }
        actions = actions
            .child(el().grow(1.))
            .child(button(
                "repair-discard",
                "Discard preview",
                p,
                ready,
                |s, _| s.reset_repair(),
            ))
            .child(apply_btn);
        results = results.child(actions);
        if let Some(reason) = &preview.skipped {
            results = results.child(
                row()
                    .key("repair-skipped")
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(badge("Skipped", BadgeTone::Error, p))
                    .child(muted(reason, p).min_w(0.).wrap_anywhere().grow(1.)),
            );
        } else if !preview.actionable() {
            results = results.child(
                row()
                    .key("repair-up-to-date")
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(badge("Up to date", BadgeTone::Success, p))
                    .child(
                        muted("No changes needed for this book.", p)
                            .min_w(0.)
                            .wrap_anywhere()
                            .grow(1.),
                    ),
            );
        } else if is_excluded {
            results = results.child(
                row()
                    .key("repair-excluded")
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(badge("Excluded", BadgeTone::Neutral, p))
                    .child(
                        muted("This book will not be modified when saving.", p)
                            .min_w(0.)
                            .wrap_anywhere()
                            .grow(1.),
                    ),
            );
        }
        let descriptions = preview.descriptions();
        if !descriptions.is_empty() {
            let mut changes = crate::theme::inset_panel(p).key("repair-changes");
            for (i, description) in descriptions.into_iter().enumerate() {
                changes = changes.child(
                    muted(description, p)
                        .key(format!("repair-desc-{i}"))
                        .min_w(0.)
                        .wrap_anywhere(),
                );
            }
            results = results.child(changes);
        }
        if let Some((old, new)) = &pane.artwork {
            let picture = |i: &Image, key: &'static str| {
                el().key(key)
                    .w(96.)
                    .h(144.)
                    .radius(8.)
                    .fill(p.surface_container_highest)
                    .pixels_fit(i.pixels(), SurfaceFit::Fit)
            };
            let placeholder_label = if pane.cover_loading {
                "Loading…"
            } else {
                "No cover"
            };
            let library = old
                .as_ref()
                .map(|img| picture(img, "repair-cover-img"))
                .unwrap_or_else(|| {
                    col()
                        .key("repair-cover-empty")
                        .w(96.)
                        .h(144.)
                        .radius(8.)
                        .fill(p.surface_container_high)
                        .center()
                        .child(muted(placeholder_label, p))
                });
            results = results.child(
                row()
                    .key("repair-artwork")
                    .gap(16.)
                    .flex_wrap()
                    .child(
                        crate::theme::inset_panel(p)
                            .w(136.)
                            .items_center()
                            .child(section("Library cover", p))
                            .child(library),
                    )
                    .child(
                        crate::theme::inset_panel(p)
                            .w(136.)
                            .items_center()
                            .child(section("Proposed cover", p))
                            .child(picture(new, "repair-cover-proposed")),
                    ),
            );
        }
        for (i, note) in preview.notes.iter().enumerate() {
            results = results.child(
                muted(note, p)
                    .key(format!("repair-note-{i}"))
                    .min_w(0.)
                    .wrap_anywhere(),
            );
        }
        panel = panel.child(results);
    }
    outer.child(panel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, ui};
    use bindery_repair::{Edition, Sources};
    use rune::{Env, Runtime};
    use std::{
        fs,
        io::Cursor,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    struct Recorded(Vec<u8>);
    impl Sources for Recorded {
        fn lookup(&mut self, store: &str, _: &str, _: bool) -> Result<Vec<Edition>, String> {
            if store != "Barnes & Noble" {
                return Ok(vec![]);
            }
            Ok(vec![Edition {
                source: store.into(),
                title: "The Harbor".into(),
                authors: vec!["Ada North".into()],
                publisher: "Harbor Press".into(),
                covers: vec!["cover".into()],
                ..Default::default()
            }])
        }
        fn download(&mut self, _: &str, _: usize) -> Result<Vec<u8>, String> {
            Ok(self.0.clone())
        }
    }
    fn previews(root: &Path, source: &mut Recorded) -> Vec<Preview> {
        bindery_repair::preview_with(
            root,
            &[1, 999],
            Mode::Merge,
            &AtomicBool::new(false),
            source,
        )
        .unwrap()
    }
    use crate::tests::click;
    #[test]
    fn review_discard_page_and_apply_from_rune() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("Library");
        bindery_catalogue::create(&root).unwrap();
        let path = work.path().join("text.txt");
        fs::write(&path, b"original text").unwrap();
        let existing_cover = {
            let img = image::RgbImage::from_pixel(120, 180, image::Rgb([40, 90, 140]));
            let mut buf = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img)
                .write_to(&mut buf, image::ImageFormat::Jpeg)
                .unwrap();
            buf.into_inner()
        };
        bindery_catalogue::add(
            &root,
            &path,
            &bindery_catalogue::Import {
                title: "The Harbor".into(),
                authors: vec!["Ada North".into()],
                fields: [("identifiers".into(), "isbn:9781736110591".into())].into(),
                cover: Some(existing_cover),
            },
        )
        .unwrap();
        let mut state = State {
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..Default::default()
        };
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        click(&mut rt, "repair-mode/segment1");
        assert_eq!(rt.state.tools.repair.mode, Mode::Wipe);
        click(&mut rt, "repair-mode/segment0");
        assert_eq!(rt.state.tools.repair.mode, Mode::Merge);
        let image = image::RgbImage::from_fn(300, 450, |x, y| {
            image::Rgb([x as u8, y as u8, (x + y) as u8])
        });
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let mut source = Recorded(bytes.into_inner());
        let load = |state: &mut State, source: &mut Recorded| {
            state.tools.repair.cancel = Some(Arc::new(AtomicBool::new(false)));
            state.received_repair(state.root().unwrap(), Ok(previews(&root, source)));
        };
        load(&mut rt.state, &mut source);
        rt.invalidate();
        assert!(rt.state.tools.repair.artwork.is_some());
        assert!(
            rt.state.tools.repair.artwork.as_ref().unwrap().0.is_none(),
            "Existing library cover should load asynchronously via repair_cover_loader"
        );
        let until = Instant::now() + Duration::from_secs(15);
        while rt.state.tools.repair.artwork.as_ref().unwrap().0.is_none() && Instant::now() < until
        {
            rt.state.poll_cover_loaders();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(rt.state.tools.repair.artwork.as_ref().unwrap().0.is_some());
        let img = &rt.state.tools.repair.artwork.as_ref().unwrap().1;
        let until = Instant::now() + Duration::from_secs(15);
        while !img.is_ready() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(img.is_ready() && !img.is_not_found());
        rt.invalidate();
        rt.frame(0.5);
        let els = rt.elements();
        let cover_rect = els
            .iter()
            .find(|e| e.key.as_deref() == Some("repair-cover-proposed"))
            .expect("repair-cover-proposed")
            .rect;
        let heading_rect = els
            .iter()
            .find(|e| e.text.as_deref() == Some("Proposed cover"))
            .expect("Proposed cover heading")
            .rect;
        // Cover is 96pt centered inside a 136pt inset_panel (12pt padding -> 112pt inner width).
        assert!(
            heading_rect[2] <= 112.0,
            "Proposed cover heading ({}pt) must fit inside 112pt inner width",
            heading_rect[2]
        );
        assert!(
            heading_rect[0] >= cover_rect[0] - 8.5
                && heading_rect[0] + heading_rect[2] <= cover_rect[0] + cover_rect[2] + 8.5,
            "Proposed cover heading {heading_rect:?} must stay within padded 136pt panel around {cover_rect:?}"
        );
        click(&mut rt, "repair-next");
        assert_eq!(rt.state.tools.repair.page, 1);
        assert!(rt.state.tools.repair.previews[1].skipped.is_some());
        click(&mut rt, "repair-previous");
        assert_eq!(rt.state.tools.repair.page, 0);
        click(&mut rt, "repair-discard");
        assert!(rt.state.tools.repair.previews.is_empty());
        assert_ne!(
            bindery_catalogue::metadata(&root, 1).unwrap()["publisher"],
            "Harbor Press"
        );
        load(&mut rt.state, &mut source);
        rt.invalidate();
        click(&mut rt, "repair-apply");
        let until = Instant::now() + Duration::from_secs(15);
        let result = loop {
            if let Some(job) = rt.state.job.take() {
                break job;
            }
            assert!(Instant::now() < until, "Timed out applying review");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(matches!(result, Ok(Update::Catalogue(_, _, _))));
        assert_eq!(
            bindery_catalogue::metadata(&root, 1).unwrap()["publisher"],
            "Harbor Press"
        );
        assert!(
            Library::open(&root).unwrap().books[0]
                .cover(&root)
                .is_some()
        );
    }
    #[test]
    fn repair_settings_add_replace_cancel_and_clear() {
        const CHILD: &str = "BINDERY_TEST_ISOLATED_REPAIR_PREFS";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::repair_ui::tests::repair_settings_add_replace_cancel_and_clear",
                ])
                .env(CHILD, "yes")
                .env("BINDERY_CONFIG_DIRECTORY", temp.path())
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "stdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr),
            );
            return;
        }
        let config = PathBuf::from(std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap());
        let root = config.join("Empty library");
        bindery_catalogue::create(&root).unwrap();
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        let prefs = config.join("plugins/ebook_metadata_repair.json");
        let value = || {
            serde_json::from_slice::<serde_json::Value>(&fs::read(&prefs).unwrap()).unwrap()["google_key"].as_str().unwrap().to_owned()
        };
        let wait = |rt: &mut Runtime<State>| {
            let mut tx = crate::Tx::default();
            for _ in 0..200 {
                if rt.state.poll_job(&mut tx) {
                    rt.invalidate();
                    rt.frame(1. / 60.);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("Repair job did not finish");
        };
        let enter = |rt: &mut Runtime<State>, text: &str| {
            click(rt, "repair-settings");
            wait(rt);
            let settings = rt.state.tools.repair.settings.as_mut().unwrap();
            assert!(settings.key.is_secure() && settings.key.is_masked());
            assert!(settings.key.text.is_empty());
            settings.key.text.push_str(text);
            rt.invalidate();
        };
        enter(&mut rt, "example-1");
        click(&mut rt, "repair-key-save");
        wait(&mut rt);
        assert_eq!(value(), "example-1");
        enter(&mut rt, "canceled-draft");
        click(&mut rt, "repair-key-cancel");
        assert_eq!(value(), "example-1");
        enter(&mut rt, "example-2");
        click(&mut rt, "repair-key-save");
        wait(&mut rt);
        assert_eq!(value(), "example-2");
        enter(&mut rt, "");
        click(&mut rt, "repair-key-clear");
        wait(&mut rt);
        assert_eq!(value(), "");
        assert!(!bindery_providers::repair::google_key_configured().unwrap());
    }

    fn make_book_library(work: &Path, name: &str, count: usize) -> PathBuf {
        let root = work.join(name);
        bindery_catalogue::create(&root).unwrap();
        let path = work.join(format!("{name}.txt"));
        fs::write(&path, b"original text").unwrap();
        for i in 0..count {
            bindery_catalogue::add(
                &root,
                &path,
                &bindery_catalogue::Import {
                    title: if i == 0 {
                        "The Harbor".into()
                    } else {
                        format!("The Harbor {i}")
                    },
                    authors: vec!["Ada North".into()],
                    fields: [("identifiers".into(), "isbn:9781736110591".into())].into(),
                    cover: None,
                },
            )
            .unwrap();
        }
        root
    }

    #[test]
    fn cancel_lookup_busy_guard_and_library_switch() {
        let work = tempfile::tempdir().unwrap();
        let root_a = make_book_library(work.path(), "LibA", 1);
        let root_b = make_book_library(work.path(), "LibB", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root_a).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");

        // preview_repair while busy must not leave a dangling cancel token.
        rt.state.busy = true;
        rt.state.preview_repair();
        assert!(rt.state.tools.repair.cancel.is_none());
        rt.state.busy = false;

        // Mid-lookup cancellation disables repair-stop, switches label, and discards partial results.
        let token = Arc::new(AtomicBool::new(false));
        rt.state.tools.repair.cancel = Some(token.clone());
        rt.state.busy = true;
        rt.invalidate();
        rt.frame(1. / 60.);
        assert!(
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("repair-stop"))
                .expect("repair-stop button")
                .focusable
        );
        click(&mut rt, "repair-stop");
        assert!(token.load(Ordering::Relaxed));
        assert_eq!(rt.state.message, "Canceling lookup…");
        assert!(
            !rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("repair-stop"))
                .expect("repair-stop button")
                .focusable,
            "repair-stop should be disabled once canceling"
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Canceling…"))
        );

        let mut source = Recorded(vec![]);
        let rows = previews(&root_a, &mut source);
        let root_a_id = rt.state.root().unwrap();
        rt.state.busy = false;
        rt.state.received_repair(root_a_id.clone(), Ok(rows));
        assert!(rt.state.tools.repair.cancel.is_none());
        assert!(rt.state.tools.repair.previews.is_empty());
        assert_eq!(rt.state.message, "Lookup canceled.");

        // Escape during an active lookup also signals cancellation.
        let esc_token = Arc::new(AtomicBool::new(false));
        rt.state.tools.repair.cancel = Some(esc_token.clone());
        rt.state.busy = true;
        rt.invalidate();
        rt.frame(1. / 60.);
        rt.key(rune::Key::Escape.into());
        rt.frame(1. / 60.);
        assert!(
            esc_token.load(Ordering::Relaxed),
            "Escape during active lookup must signal repair cancel token"
        );
        assert_eq!(rt.state.message, "Canceling lookup…");
        rt.state.busy = false;
        rt.state.tools.repair.cancel = None;

        // Switching library signals any in-flight cancel token and stale callbacks do not clobber status.
        let token2 = Arc::new(AtomicBool::new(false));
        rt.state.tools.repair.cancel = Some(token2.clone());
        rt.state.set_library(Library::open(&root_b).unwrap());
        assert!(
            token2.load(Ordering::Relaxed),
            "library switch must signal in-flight repair cancel token"
        );
        rt.state.set_success("Switched to LibB.");
        rt.state.received_repair(root_a_id, Ok(vec![]));
        assert_eq!(
            rt.state.message, "Switched to LibB.",
            "stale repair callback from previous library must not overwrite status"
        );
    }

    #[test]
    fn partial_apply_failure_reports_counts_and_error_level() {
        let work = tempfile::tempdir().unwrap();
        let root = make_book_library(work.path(), "PartialLib", 2);
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");

        struct TwoBooks;
        impl Sources for TwoBooks {
            fn lookup(&mut self, store: &str, _: &str, _: bool) -> Result<Vec<Edition>, String> {
                if store != "Barnes & Noble" {
                    return Ok(vec![]);
                }
                Ok(vec![
                    Edition {
                        source: store.into(),
                        title: "The Harbor".into(),
                        authors: vec!["Ada North".into()],
                        publisher: "Harbor Press".into(),
                        ..Default::default()
                    },
                    Edition {
                        source: store.into(),
                        title: "The Harbor 1".into(),
                        authors: vec!["Ada North".into()],
                        publisher: "Harbor Press".into(),
                        ..Default::default()
                    },
                ])
            }
            fn download(&mut self, _: &str, _: usize) -> Result<Vec<u8>, String> {
                Ok(vec![])
            }
        }
        let rows = bindery_repair::preview_with(
            &root,
            &[1, 2],
            Mode::Merge,
            &AtomicBool::new(false),
            &mut TwoBooks,
        )
        .unwrap();
        assert_eq!(rows.iter().filter(|p| p.actionable()).count(), 2);

        // Mutate book 2 after preview so its snapshot check fails on apply.
        bindery_catalogue::edit(
            &root,
            2,
            &[("publisher".into(), "Concurrent Edit".into())].into(),
            None,
        )
        .unwrap();

        rt.state.tools.repair.cancel = Some(Arc::new(AtomicBool::new(false)));
        let root_id = rt.state.root().unwrap();
        rt.state.received_repair(root_id, Ok(rows));
        rt.invalidate();
        click(&mut rt, "repair-apply");
        assert_eq!(rt.state.message, "Saving 2 repairs…");

        let mut tx = crate::Tx::default();
        let until = Instant::now() + Duration::from_secs(15);
        while !rt.state.poll_job(&mut tx) {
            assert!(Instant::now() < until, "Timed out applying partial repair");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
        assert!(
            rt.state
                .message
                .starts_with("Repaired 1 book; 1 failed: The Harbor 1:"),
            "unexpected partial failure status: {}",
            rt.state.message
        );
        assert_eq!(
            bindery_catalogue::metadata(&root, 1).unwrap()["publisher"],
            "Harbor Press"
        );
        assert_eq!(
            bindery_catalogue::metadata(&root, 2).unwrap()["publisher"],
            "Concurrent Edit"
        );
    }

    #[test]
    fn wipe_confirmation_warning_and_tab_reset_behavior() {
        let work = tempfile::tempdir().unwrap();
        let root = make_book_library(work.path(), "WipeLib", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        click(&mut rt, "repair-mode/segment1");
        assert_eq!(rt.state.tools.repair.mode, Mode::Wipe);

        let mut source = Recorded(vec![]);
        let rows = bindery_repair::preview_with(
            &root,
            &[1],
            Mode::Wipe,
            &AtomicBool::new(false),
            &mut source,
        )
        .unwrap();
        rt.state.tools.repair.cancel = Some(Arc::new(AtomicBool::new(false)));
        let root_id = rt.state.root().unwrap();
        rt.state.received_repair(root_id, Ok(rows));
        rt.invalidate();
        rt.frame(1. / 60.);
        assert!(
            rt.find("repair-wipe-warning").is_some(),
            "Wipe confirmation stage must show a Wipe warning"
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Wipe and save 1 repair")),
            "Wipe confirmation stage must label apply button destructively"
        );

        // Direct Tools::set_tab (e.g. Tools -> Preferences) leaving Tab::Repair must clear previews.
        rt.state.tools.select_preferences_tab();
        assert!(rt.state.tools.repair.previews.is_empty());

        // Re-entering Tab::Repair via open_tools() after checking books should default scope to Checked.
        click(&mut rt, "library-settings");
        click(&mut rt, "edition-repair");
        rt.state.close_tools();
        rt.state.selected_books.insert(1);
        rt.state.open_tools();
        assert_eq!(rt.state.tools.repair.scope, RepairScope::Checked);
    }

    #[test]
    fn per_book_exclude_skips_book_on_apply() {
        let work = tempfile::tempdir().unwrap();
        let root = make_book_library(work.path(), "ExcludeLib", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");

        let mut source = Recorded(vec![]);
        let rows = bindery_repair::preview_with(
            &root,
            &[1],
            Mode::Merge,
            &AtomicBool::new(false),
            &mut source,
        )
        .unwrap();
        rt.state.tools.repair.cancel = Some(Arc::new(AtomicBool::new(false)));
        let root_id = rt.state.root().unwrap();
        rt.state.received_repair(root_id, Ok(rows));
        rt.invalidate();
        rt.frame(1. / 60.);
        assert!(rt.find("repair-toggle-include").is_some());

        // Excluding the only actionable book drops the save count to 0 and shows the Excluded badge.
        click(&mut rt, "repair-toggle-include");
        assert!(rt.find("repair-excluded").is_some());
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Save 0 repairs"))
        );

        // Committing while excluded leaves the book untouched.
        rt.state.test_commit_repair();
        let mut tx = crate::Tx::default();
        let until = Instant::now() + Duration::from_secs(15);
        while !rt.state.poll_job(&mut tx) {
            assert!(Instant::now() < until, "Timed out applying excluded repair");
            thread::sleep(Duration::from_millis(10));
        }
        let meta = bindery_catalogue::metadata(&root, 1).unwrap();
        assert_eq!(meta["publisher"], "");
    }

    #[test]
    fn local_decision_model_settings_not_installed_and_remove() {
        const CHILD: &str = "BINDERY_TEST_ISOLATED_REPAIR_MODEL";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::repair_ui::tests::local_decision_model_settings_not_installed_and_remove",
                ])
                .env(CHILD, "yes")
                .env("BINDERY_CONFIG_DIRECTORY", temp.path().join("cfg"))
                .env("BINDERY_MODEL_DIR", temp.path().join("models"))
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "stdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr),
            );
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let root = make_book_library(work.path(), "ModelLib", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        let wait = |rt: &mut Runtime<State>| {
            let mut tx = crate::Tx::default();
            for _ in 0..200 {
                if rt.state.poll_job(&mut tx) {
                    rt.invalidate();
                    rt.frame(1. / 60.);
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("Repair settings job did not finish");
        };

        // 1. Not installed state on opening Repair settings.
        click(&mut rt, "repair-settings");
        wait(&mut rt);
        assert!(rt.find("repair-model-section").is_some());
        assert!(rt.find("repair-model-download").is_some());
        assert!(rt.find("repair-model-remove").is_none());
        let expected_summary = format!(
            "{} (~{} MB)",
            decision::MODEL_LABEL,
            bytes_to_mb(decision::MODEL_TOTAL_BYTES)
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Local decision model"))
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Not installed"))
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some(expected_summary.as_str()))
        );

        // 2. Populate exact-size sparse files in isolated BINDERY_MODEL_DIR and reload settings.
        let model_dir = decision::model_dir().unwrap();
        fs::create_dir_all(&model_dir).unwrap();
        let gguf = fs::File::create(model_dir.join("onepass-qwen3-0.6b-Q4_K_M.gguf")).unwrap();
        gguf.set_len(396_704_608).unwrap();
        let tok = fs::File::create(model_dir.join("tokenizer.json")).unwrap();
        tok.set_len(11_422_650).unwrap();
        assert_eq!(
            decision::model_status(),
            ModelStatus::Installed {
                bytes: decision::MODEL_TOTAL_BYTES
            }
        );

        click(&mut rt, "repair-key-cancel");
        click(&mut rt, "repair-settings");
        wait(&mut rt);
        assert!(rt.find("repair-model-remove").is_some());
        assert!(rt.find("repair-model-download").is_none());
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Installed"))
        );

        // 3. Remove model cleans up files, reports freed MB, and switches UI back to Not installed.
        click(&mut rt, "repair-model-remove");
        wait(&mut rt);
        assert_eq!(
            rt.state.message,
            "Local decision model removed (~408 MB cached files deleted)."
        );
        assert_eq!(decision::model_status(), ModelStatus::NotInstalled);
        assert!(rt.find("repair-model-download").is_some());
        assert!(rt.find("repair-model-remove").is_none());
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Not installed"))
        );
    }

    #[test]
    fn local_decision_model_cancel_download_and_stale_guards() {
        let work = tempfile::tempdir().unwrap();
        let root_a = make_book_library(work.path(), "ModelLibA", 1);
        let root_b = make_book_library(work.path(), "ModelLibB", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root_a).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        rt.state
            .on_repair_settings_loaded(false, ModelStatus::NotInstalled);

        // Simulate active download with live decimal-MB AtomicU64 progress.
        let token = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicU64::new(128 * 1_000_000));
        let total = decision::MODEL_TOTAL_BYTES;
        {
            let st = rt.state.tools.repair.settings.as_mut().unwrap();
            st.configured = true;
            st.key.text.push_str("draft-key");
            st.model_cancel = Some(token.clone());
            st.model_progress = Some((done, total));
        }
        rt.state.busy = true;
        rt.invalidate();
        rt.frame(1. / 60.);

        // Busy guards must not clobber active download state.
        rt.state.download_repair_model();
        rt.state.remove_repair_model();
        assert!(
            Arc::ptr_eq(
                rt.state
                    .tools
                    .repair
                    .settings
                    .as_ref()
                    .unwrap()
                    .model_cancel
                    .as_ref()
                    .unwrap(),
                &token
            ),
            "download_repair_model while busy must not replace model_cancel"
        );

        // While downloading, API key buttons and Back button must be disabled.
        for key in ["repair-key-save", "repair-key-clear", "repair-key-cancel"] {
            assert!(
                !rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .expect(key)
                    .focusable,
                "{key} must be disabled while model download is in progress"
            );
        }

        assert!(rt.find("repair-model-download").is_none());
        assert!(rt.find("repair-model-progress-bar").is_some());
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Downloading"))
        );
        assert!(
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("repair-model-cancel"))
                .expect("repair-model-cancel button")
                .focusable
        );
        let expected_progress = format!("Downloading… 128 / {} MB", bytes_to_mb(total));
        assert_eq!(bytes_to_mb(total), 408);
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some(expected_progress.as_str()))
        );

        // Clicking Cancel download signals token, disables button, and relabels to Canceling…
        click(&mut rt, "repair-model-cancel");
        assert!(token.load(Ordering::Relaxed));
        assert_eq!(rt.state.message, "Canceling model download…");
        assert!(
            !rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("repair-model-cancel"))
                .expect("repair-model-cancel button")
                .focusable,
            "repair-model-cancel must be disabled once canceling"
        );
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Canceling…"))
        );

        // Completion clears progress/token and reports cancellation.
        let root_a_id = rt.state.root().unwrap();
        rt.state.busy = false;
        rt.state.on_repair_model_downloaded(
            root_a_id.clone(),
            Err("download canceled".into()),
            ModelStatus::NotInstalled,
        );
        rt.invalidate();
        rt.frame(1. / 60.);
        assert_eq!(rt.state.message, "Model download canceled.");
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
        assert!(rt.find("repair-model-download").is_some());
        assert!(
            rt.state
                .tools
                .repair
                .settings
                .as_ref()
                .unwrap()
                .model_progress
                .is_none()
        );

        // Non-canceled download failure reports StatusLevel::Error with the error text.
        rt.state
            .tools
            .repair
            .settings
            .as_mut()
            .unwrap()
            .model_cancel = Some(Arc::new(AtomicBool::new(false)));
        rt.state.on_repair_model_downloaded(
            root_a_id.clone(),
            Err("network timeout".into()),
            ModelStatus::NotInstalled,
        );
        assert_eq!(rt.state.message, "network timeout");
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

        // Cancel-vs-completion race: if download finished Ok(()) + Installed right as Cancel was
        // clicked, UI must report Installed (Success), not Canceled.
        let race_token = Arc::new(AtomicBool::new(true));
        rt.state
            .tools
            .repair
            .settings
            .as_mut()
            .unwrap()
            .model_cancel = Some(race_token);
        rt.state.on_repair_model_downloaded(
            root_a_id.clone(),
            Ok(()),
            ModelStatus::Installed {
                bytes: decision::MODEL_TOTAL_BYTES,
            },
        );
        rt.invalidate();
        rt.frame(1. / 60.);
        assert_eq!(rt.state.message, "Local decision model installed.");
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
        assert!(rt.find("repair-model-remove").is_some());

        // Escape while busy during an active download signals model_cancel without closing settings.
        let token2 = Arc::new(AtomicBool::new(false));
        {
            let st = rt.state.tools.repair.settings.as_mut().unwrap();
            st.model_status = ModelStatus::NotInstalled;
            st.model_cancel = Some(token2.clone());
        }
        rt.state.busy = true;
        rt.invalidate();
        rt.frame(1. / 60.);
        rt.key(rune::Key::Escape.into());
        rt.frame(1. / 60.);
        assert!(
            token2.load(Ordering::Relaxed),
            "Escape during active model download must signal model_cancel"
        );
        assert!(
            rt.state.tools.repair.settings.is_some(),
            "Escape during active model download must keep settings open until download exits"
        );
        assert_eq!(rt.state.message, "Canceling model download…");
        assert!(
            rt.elements()
                .into_iter()
                .any(|e| e.text.as_deref() == Some("Canceling…"))
        );

        // Closing Tools prevents late completion from overwriting the status banner.
        rt.state.busy = false;
        rt.state.close_tools();
        rt.state.set_success("Returned to library.");
        rt.state.on_repair_model_downloaded(
            root_a_id.clone(),
            Ok(()),
            ModelStatus::Installed {
                bytes: decision::MODEL_TOTAL_BYTES,
            },
        );
        assert_eq!(
            rt.state.message, "Returned to library.",
            "late model completion must not overwrite status banner after Tools closed"
        );

        // Switching library signals in-flight model_cancel and stale callbacks do not clobber status.
        rt.state.open_tools();
        rt.state
            .on_repair_settings_loaded(false, ModelStatus::NotInstalled);
        let token3 = Arc::new(AtomicBool::new(false));
        rt.state
            .tools
            .repair
            .settings
            .as_mut()
            .unwrap()
            .model_cancel = Some(token3.clone());
        rt.state.set_library(Library::open(&root_b).unwrap());
        assert!(
            token3.load(Ordering::Relaxed),
            "library switch must signal in-flight model_cancel token"
        );
        rt.state.set_success("Switched to ModelLibB.");
        rt.state.on_repair_model_downloaded(
            root_a_id.clone(),
            Ok(()),
            ModelStatus::Installed {
                bytes: decision::MODEL_TOTAL_BYTES,
            },
        );
        rt.state
            .on_repair_model_removed(root_a_id, Ok(()), ModelStatus::NotInstalled);
        assert_eq!(
            rt.state.message, "Switched to ModelLibB.",
            "stale model callbacks from previous library must not overwrite status"
        );
    }

    #[test]
    fn conflict_resolution_toggle_tracks_model_install_and_remove() {
        const CHILD: &str = "BINDERY_TEST_ISOLATED_RESOLVER_TOGGLE";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::repair_ui::tests::conflict_resolution_toggle_tracks_model_install_and_remove",
                ])
                .env(CHILD, "yes")
                .env("BINDERY_CONFIG_DIRECTORY", temp.path().join("cfg"))
                .env("BINDERY_MODEL_DIR", temp.path().join("models"))
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "stdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr),
            );
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let root = make_book_library(work.path(), "ResolverLib", 1);
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "primary-nav/segments/#0/segment2");
        click(&mut rt, "edition-repair");
        let wait = |rt: &mut Runtime<State>| {
            let mut tx = crate::Tx::default();
            for _ in 0..200 {
                if rt.state.poll_job(&mut tx) {
                    rt.invalidate();
                    rt.frame(1. / 60.);
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("Repair job did not finish");
        };

        // 1. Not installed: disabled at "Deterministic rules" (clicking "Local model" is a no-op).
        assert!(!rt.state.tools.repair.model_installed);
        assert!(!rt.state.tools.repair.use_local_model);
        click(&mut rt, "repair-resolver/segment1");
        assert!(
            !rt.state.tools.repair.use_local_model,
            "Conflict resolution toggle must be disabled when model is not installed"
        );
        assert!(rt.elements().into_iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Using deterministic 4-store rules. Download the optional local model in Repair settings… to enable on-device tie-breaking.",
                )
        }));

        // 2. Install model files into isolated BINDERY_MODEL_DIR and complete download.
        let model_dir = decision::model_dir().unwrap();
        fs::create_dir_all(&model_dir).unwrap();
        let gguf = fs::File::create(model_dir.join("onepass-qwen3-0.6b-Q4_K_M.gguf")).unwrap();
        gguf.set_len(396_704_608).unwrap();
        let tok = fs::File::create(model_dir.join("tokenizer.json")).unwrap();
        tok.set_len(11_422_650).unwrap();
        let root_id = rt.state.root().unwrap();
        rt.state.on_repair_model_downloaded(
            root_id,
            Ok(()),
            ModelStatus::Installed {
                bytes: decision::MODEL_TOTAL_BYTES,
            },
        );
        rt.invalidate();
        rt.frame(1. / 60.);

        assert!(rt.state.tools.repair.model_installed);
        assert!(rt.state.tools.repair.use_local_model);
        assert!(rt.elements().into_iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Uses the local model (~408 MB) to resolve conflicting titles, publishers, and promotional subtitles; falls back to deterministic rules below 80% confidence.",
                )
        }));

        // 3. Toggle to "Deterministic rules" and back to "Local model".
        click(&mut rt, "repair-resolver/segment0");
        assert!(!rt.state.tools.repair.use_local_model);
        assert!(rt.elements().into_iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Uses deterministic 4-store per-field rules without loading the local model.",
                )
        }));

        click(&mut rt, "repair-resolver/segment1");
        assert!(rt.state.tools.repair.use_local_model);
        assert!(rt.elements().into_iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Uses the local model (~408 MB) to resolve conflicting titles, publishers, and promotional subtitles; falls back to deterministic rules below 80% confidence.",
                )
        }));

        // 4. Remove model via Repair settings resets toggle back to disabled "Deterministic rules".
        click(&mut rt, "repair-settings");
        wait(&mut rt);
        click(&mut rt, "repair-model-remove");
        wait(&mut rt);
        click(&mut rt, "repair-key-cancel");
        assert!(!rt.state.tools.repair.model_installed);
        assert!(!rt.state.tools.repair.use_local_model);
        click(&mut rt, "repair-resolver/segment1");
        assert!(
            !rt.state.tools.repair.use_local_model,
            "Conflict resolution toggle must disable again after removing model"
        );
        assert!(rt.elements().into_iter().any(|e| {
            e.text.as_deref()
                == Some(
                    "Using deterministic 4-store rules. Download the optional local model in Repair settings… to enable on-device tie-breaking.",
                )
        }));
    }
}
