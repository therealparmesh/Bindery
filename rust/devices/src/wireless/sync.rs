//! Apply negotiated reader changes only after the configured handshake succeeds.
use super::{Event, LibraryIdentity, peer::Peer};
use crate::{DeviceBook, TransferBook};
use base64::Engine;
use bindery_catalogue::{custom, wireless_sync};
use chrono::Utc;
use rusqlite::{OpenFlags, OptionalExtension};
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
    pub(super) fn synchronize(&mut self, inventory: &mut [Value]) -> io::Result<()> {
        let Some(root) = self.sync.root.clone() else {
            return Ok(());
        };
        if !self.sync.read() && !self.sync.formats() {
            return Ok(());
        }
        let now = Utc::now();
        let mut changed = false;
        let mut marks_changed = false;
        let mut future = Vec::new();
        let mut updates = Vec::new();
        let mut files = Vec::new();
        for item in inventory.iter() {
            DeviceBook::from_metadata(item)?;
        }
        for (index, item) in inventory.iter_mut().enumerate() {
            let decision = wireless_sync::synchronize(
                &root,
                Some(&self.sync.library),
                &self.sync.options,
                item,
                now,
            )
            .map_err(io::Error::other)?;
            let Some(id) = decision.id else { continue };
            changed |= decision.changed;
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
                    self.call(17, json!({"messageKind":3,"message":msg}))?;
                }
            }
            if decision.future {
                future.push(item["title"].as_str().unwrap_or("Unknown").to_owned());
                let msg = "You have book formats in your library with dates in the future. See calibre for details";
                if self.sync.seen_warnings.insert(msg.into()) {
                    self.call(17, json!({"messageKind":3,"message":msg}))?;
                }
            }
            if decision.format.is_none() && !decision.metadata_due {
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
            let user_metadata =
                Value::Object(custom::device_fields(&root, Some(id)).map_err(io::Error::other)?);
            let candidate = TransferBook::from_library(&root, id, &accepted);
            if candidate
                .as_ref()
                .is_ok_and(|b| b.metadata["uuid"] != item["uuid"])
            {
                continue;
            }
            if decision.format.is_some() {
                let mut book = candidate?;
                if crate::require_same_book(
                    &path,
                    book.metadata["uuid"].as_str(),
                    item["uuid"].as_str(),
                )
                .is_err()
                {
                    continue;
                }
                book.metadata["user_metadata"] = user_metadata;
                self.sync.apply_read_state(&mut book.metadata);
                files.push((index, path, book));
            } else {
                let mut fresh = match candidate {
                    Ok(book) => self.metadata(&book),
                    Err(_) => {
                        // A reader can retain a book after its format was removed locally.
                        let library =
                            bindery_catalogue::metadata(&root, id).map_err(io::Error::other)?;
                        if library["uuid"] != item["uuid"] {
                            continue;
                        }
                        let mut m = json!({});
                        for key in [
                            "title",
                            "authors",
                            "author_sort",
                            "title_sort",
                            "identifiers",
                            "tags",
                            "languages",
                            "uuid",
                        ] {
                            m[key] = library[key].clone();
                        }
                        for key in ["series", "publisher", "comments"] {
                            m[key] = match library[key].as_str().map(str::trim) {
                                Some(s) if !s.is_empty() => json!(library[key].as_str().unwrap()),
                                _ => Value::Null,
                            };
                        }
                        m["series_index"] = if m["series"].is_null() {
                            Value::Null
                        } else {
                            library["series_index"].clone()
                        };
                        for key in ["last_modified", "pubdate", "timestamp"] {
                            m[key] = match library[key].as_str() {
                                Some(s) if !s.is_empty() && !s.starts_with("0101-01-01") => {
                                    json!(s.replace(' ', "T"))
                                }
                                _ => json!("None"),
                            };
                        }
                        m["rating"] = match library["rating"].as_f64() {
                            Some(r) if r.is_finite() && r > 0.0 => json!(r * 2.0),
                            _ => Value::Null,
                        };
                        if let Ok(db) = crate::folder::open_sqlite(
                            &root.join("metadata.db"),
                            OpenFlags::SQLITE_OPEN_READ_ONLY,
                        ) && let Ok(Some(rel_dir)) = db
                            .query_row("SELECT path FROM books WHERE id=?", [id], |r| {
                                r.get::<_, String>(0)
                            })
                            .optional()
                            && let Ok(Some(cover)) = crate::covers::thumbnail_fit_from_dir(
                                &root.join(rel_dir),
                                self.cover_width,
                                self.cover_height,
                                self.cover_quality,
                            )
                        {
                            m["thumbnail"] = json!([
                                cover.width,
                                cover.height,
                                base64::engine::general_purpose::STANDARD.encode(&cover.jpeg)
                            ]);
                        }
                        m
                    }
                };
                fresh["user_metadata"] = user_metadata;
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
        if !updates.is_empty() {
            self.send_metadata(&updates, inventory.iter(), false)?;
        }
        let transfer_error = match self.refresh_formats(files, inventory) {
            Ok(()) => None,
            Err(e)
                if e.get_ref()
                    .is_some_and(|v| v.is::<super::peer::TransferRefused>()) =>
            {
                Some(e.to_string())
            }
            Err(e) => return Err(e),
        };
        let report_transfer = transfer_error.is_some() || self.sync.format_update_failed;
        self.sync.format_update_failed = transfer_error.is_some();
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
