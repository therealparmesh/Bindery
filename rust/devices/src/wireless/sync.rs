//! Apply negotiated reader changes only after the configured handshake succeeds.
use super::{Event, LibraryIdentity, peer::Peer};
use crate::{DeviceBook, TransferBook, folder};
use bindery_catalogue::wireless_sync;
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Sync {
    pub root: Option<PathBuf>,
    library: String,
    options: Value,
    seen_warnings: BTreeSet<String>,
    marks: BTreeSet<i64>,
    initialized_marks: bool,
    format_update_failed: bool,
    pub event: Option<Event>,
}
impl Sync {
    pub(super) fn configure(&mut self, library: &LibraryIdentity, handshake: &Value) {
        self.root = library.root.clone();
        self.library = library.uuid.clone();
        self.options = json!({
            "isReadSyncCol":handshake["isReadSyncCol"], "isReadDateSyncCol":handshake["isReadDateSyncCol"],
            "willAskForUpdateBooks":handshake["willAskForUpdateBooks"], "setTempMarkWhenReadInfoSynced":handshake["setTempMarkWhenReadInfoSynced"]
        });
    }
    pub(super) fn read(&self) -> bool {
        self.root.is_some()
            && ["isReadSyncCol", "isReadDateSyncCol"]
                .iter()
                .any(|key| self.options[key].as_str().is_some_and(|v| !v.is_empty()))
    }
    pub(super) fn formats(&self) -> bool {
        self.root.is_some() && self.options["willAskForUpdateBooks"] == true
    }
    pub(super) fn apply_read_state(&self, metadata: &mut Value) {
        for (setting, attr, expected_kind) in [
            ("isReadSyncCol", "_is_read_", "bool"),
            ("isReadDateSyncCol", "_last_read_date_", "datetime"),
        ] {
            if let Some(key) = self.options[setting].as_str().filter(|s| !s.is_empty())
                && let Some(col) = metadata["user_metadata"].get(key)
                && col["datatype"].as_str() == Some(expected_kind)
            {
                let value = &col["#value#"];
                metadata[attr] = if value == "None" {
                    Value::Null
                } else {
                    value.clone()
                };
            }
        }
    }
}

impl Peer {
    pub(super) fn synchronize(
        &mut self,
        inventory: &mut [Value],
        sent_sideloads: bool,
    ) -> io::Result<()> {
        let Some(root) = self.sync.root.clone() else {
            return Ok(());
        };
        let now = Utc::now();
        let mut marks_changed = false;
        let mut future = Vec::new();
        let mut updates = Vec::new();
        let mut files = Vec::new();
        let mut candidate_errors = Vec::new();
        for item in inventory.iter() {
            DeviceBook::from_metadata(item)?;
        }
        let decisions = wireless_sync::synchronize_inventory(
            &root,
            Some(&self.sync.library),
            &self.sync.options,
            inventory,
            now,
        )
        .map_err(io::Error::other)?;
        // Read-status/date writes are already committed in metadata.db; capture
        // `changed` up front so an early post_db() error never drops the UI refresh.
        let changed = decisions.iter().any(|d| d.changed);
        let post_db = || -> io::Result<Option<String>> {
            for (index, (item, decision)) in inventory.iter_mut().zip(decisions).enumerate() {
                let Some(id) = decision.id else { continue };
                if self.sync.read()
                    && self.sync.options["setTempMarkWhenReadInfoSynced"] == true
                    && decision.warnings.is_empty()
                {
                    if !self.sync.initialized_marks {
                        marks_changed = true;
                        self.sync.initialized_marks = true;
                    }
                    if decision.marked && self.sync.marks.insert(id) {
                        marks_changed = true;
                    }
                }
                for msg in decision.warnings {
                    if self.sync.seen_warnings.insert(msg.clone()) {
                        self.display_toast(&msg)?;
                    }
                }
                if decision.future {
                    future.push(item["title"].as_str().unwrap_or("Unknown").to_owned());
                    let msg = "You have book formats in your library with dates in the future. See calibre for details";
                    if self.sync.seen_warnings.insert(msg.into()) {
                        self.display_toast(msg)?;
                    }
                }
                let cover_changed = item["thumbnail"].as_array().is_some_and(|dims| {
                    let width = dims.first().and_then(Value::as_u64);
                    let height = dims.get(1).and_then(Value::as_u64);
                    match self.cover_width {
                        Some(w) => {
                            width != Some(w.into()) || height != Some(self.cover_height.into())
                        }
                        None => width.max(height) != Some(self.cover_height.into()),
                    }
                });
                if decision.format.is_none() && !decision.metadata_due && !cover_changed {
                    continue;
                }
                let path = item["lpath"].as_str().unwrap_or_default().to_owned();
                let ext = Path::new(&path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let mut accepted = vec![ext.to_owned()];
                if decision.format.is_none() {
                    accepted.extend(self.formats.iter().cloned());
                }
                let candidate = TransferBook::from_wireless_library(&root, id, &accepted);
                let same_uuid = |a: &Value, b: &Value| {
                    a.as_str()
                        .zip(b.as_str())
                        .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y))
                };
                if candidate
                    .as_ref()
                    .is_ok_and(|b| !same_uuid(&b.metadata["uuid"], &item["uuid"]))
                {
                    continue;
                }
                if decision.format.is_some() {
                    let mut book = match candidate {
                        Ok(book) => book,
                        Err(e) => {
                            candidate_errors.push(format!("{path}: {e}"));
                            continue;
                        }
                    };
                    if crate::require_same_book(
                        &path,
                        book.metadata["uuid"].as_str(),
                        item["uuid"].as_str(),
                    )
                    .is_err()
                    {
                        continue;
                    }
                    self.sync.apply_read_state(&mut book.metadata);
                    files.push((index, path, book));
                } else {
                    let fresh = match candidate {
                        Ok(book) => self.metadata(&book),
                        Err(_) => {
                            // A reader can retain a book after its format was removed locally.
                            let library =
                                bindery_catalogue::metadata(&root, id).map_err(io::Error::other)?;
                            if !same_uuid(&library["uuid"], &item["uuid"]) {
                                continue;
                            }
                            let mut m = json!({ "thumbnail": Value::Null });
                            folder::apply_library_metadata(&mut m, &library, &root, id)?;
                            let dir = library["path"].as_str().and_then(|rel_dir| {
                                folder::verify_no_symlinks_within(&root, &root.join(rel_dir)).ok()
                            });
                            self.decorate_metadata(dir.as_deref(), &mut m);
                            m
                        }
                    };
                    if !decision.metadata_due && fresh.get("thumbnail") == item.get("thumbnail") {
                        continue;
                    }
                    for (key, value) in fresh.as_object().into_iter().flatten() {
                        if !matches!(
                            key.as_str(),
                            "lpath" | "path" | "size" | "device_collections"
                        ) {
                            item[key] = value.clone();
                        }
                    }
                    self.sync.apply_read_state(item);
                    item.as_object_mut().unwrap().remove("_sync_type_");
                    updates.push(item.clone());
                }
            }
            // A zero-count SEND_BOOKLISTS still closes the inventory exchange
            // and carries collections when every cached record is current.
            if (!updates.is_empty() || !sent_sideloads)
                && let Some(collections) = self.send_metadata(&updates, inventory.iter(), true)?
            {
                super::cache::remember_collections_in_slice(inventory, &collections);
            }
            match self.refresh_formats(files, inventory) {
                Ok(()) => Ok((!candidate_errors.is_empty()).then(|| candidate_errors.join("\n"))),
                Err(e)
                    if e.get_ref()
                        .is_some_and(|v| v.is::<super::peer::TransferRefused>()) =>
                {
                    candidate_errors.push(e.to_string());
                    Ok(Some(candidate_errors.join("\n")))
                }
                Err(e) => Err(e),
            }
        };
        let transfer_error = match post_db() {
            Ok(err) => err,
            Err(e) => {
                if changed || marks_changed || !future.is_empty() {
                    self.sync.event = Some(Event::Synchronized {
                        changed,
                        marks: marks_changed.then(|| self.sync.marks.iter().copied().collect()),
                        future,
                        transfer_error: Some(e.to_string()),
                    });
                }
                return Err(e);
            }
        };
        let report_transfer = transfer_error.is_some() || self.sync.format_update_failed;
        self.sync.format_update_failed = transfer_error.is_some();
        crate::diag::record(
            "wireless",
            "sync_ok",
            format_args!(
                "reader={} books={} changed={changed} marks_changed={marks_changed} future={} transfer_err={}",
                crate::diag::quote(&self.name),
                inventory.len(),
                future.len(),
                transfer_error.is_some(),
            ),
        );
        if changed || marks_changed || !future.is_empty() || report_transfer {
            self.sync.event = Some(Event::Synchronized {
                changed,
                marks: marks_changed.then(|| self.sync.marks.iter().copied().collect()),
                future,
                transfer_error,
            });
        }
        Ok(())
    }
}
