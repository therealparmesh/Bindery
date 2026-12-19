//! Review same-title imports before changing an existing edition.
use crate::{
    Library, State, Update,
    theme::Palette,
    ui::{
        BadgeTone, badge, button, card, elevated_card, filled_button, heading, headline, muted,
        status_banner, title_sm, tonal_button, top_bar,
    },
};
use bindery_catalogue::{add, add_unless_same_title, read_import, update_duplicate_with_status};
use rune::{El, col, row};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone)]
pub struct Incoming {
    file: PathBuf,
    title: String,
    authors: Vec<String>,
    candidates: Vec<(i64, String)>,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Default)]
pub struct Batch {
    pub pending: VecDeque<Incoming>,
    added: usize,
    updated: usize,
    skipped: usize,
    notes: Vec<String>,
    had_errors: bool,
    replace: bool,
}

pub enum Choice {
    New,
    Update(i64, String),
    Skip,
}

impl Batch {
    pub(crate) fn set_replace(&mut self, replace: bool) {
        self.replace = replace;
    }
    pub fn read(root: &Path, files: Vec<PathBuf>) -> Self {
        let mut batch = Self {
            replace: bindery_catalogue::preferences::replace_duplicate_formats(),
            ..Default::default()
        };
        let canonical_root = root.canonicalize().ok();
        let merge = bindery_catalogue::automerge::AutoMerge::configured();
        let mut expanded = Vec::with_capacity(files.len());
        for path in files {
            if path.is_dir() {
                match crate::collect_folder_books(&path, Some(root)) {
                    Ok(found) if found.is_empty() => {
                        batch.had_errors = true;
                        batch.notes.push(format!(
                            "No supported ebook files found in {}.",
                            path.display()
                        ));
                    }
                    Ok(found) => expanded.extend(found),
                    Err(e) => {
                        batch.had_errors = true;
                        batch.notes.push(format!("{}: {e}", path.display()));
                    }
                }
            } else if let Some(lib_root) = &canonical_root
                && path.canonicalize().is_ok_and(|p| p.starts_with(lib_root))
            {
                batch.had_errors = true;
                batch.notes.push(format!(
                    "{}: Already inside the active library.",
                    path.display()
                ));
            } else {
                expanded.push(path);
            }
        }
        for file in expanded {
            if let Err(e) = batch.consider(root, &file, merge.as_ref()) {
                batch.had_errors = true;
                batch.notes.push(format!("{}: {e}", file.display()));
            }
        }
        batch
    }
    pub(crate) fn consider(
        &mut self,
        root: &Path,
        file: &Path,
        merge: Option<&bindery_catalogue::automerge::AutoMerge>,
    ) -> bindery_catalogue::Result<()> {
        let stat = fs::metadata(file)?;
        let (mi, warning) = read_import(file);
        if let Some(warning) = warning {
            self.notes.push(warning);
        }
        if let Some(merge) = merge {
            let (added, updated) = merge.import(root, file, &mi)?;
            self.added += added;
            self.updated += updated;
            if added == 0 && updated == 0 {
                self.skipped += 1;
            }
        } else if add_unless_same_title(root, file, &mi)?.is_some() {
            self.added += 1;
        } else {
            let candidates = bindery_catalogue::same_title_editions(root, &mi.title)?;
            self.pending.push_back(Incoming {
                file: file.to_owned(),
                title: mi.title,
                authors: mi.authors,
                candidates,
                size: stat.len(),
                modified: stat.modified().ok(),
            });
        }
        Ok(())
    }
    pub fn status_level(&self) -> crate::theme::StatusLevel {
        if self.had_errors {
            crate::theme::StatusLevel::Error
        } else if self.added == 0 && self.updated == 0 {
            crate::theme::StatusLevel::Info
        } else {
            crate::theme::StatusLevel::Success
        }
    }
    pub fn summary(&self) -> String {
        let mut msg = format!(
            "Added {}.",
            crate::theme::plural(self.added, "book", "books")
        );
        if self.updated != 0 {
            msg.push_str(&format!(
                " Updated {}.",
                crate::theme::plural(self.updated, "existing book", "existing books")
            ));
        }
        if self.skipped != 0 {
            msg.push_str(&format!(
                " Skipped {}.",
                crate::theme::plural(self.skipped, "duplicate", "duplicates")
            ));
        }
        for note in &self.notes {
            msg.push('\n');
            msg.push_str(note);
        }
        msg
    }
    fn apply(&mut self, root: &Path, choice: Choice) -> bindery_catalogue::Result<()> {
        let input = self.pending.front().ok_or("No duplicate selected.")?;
        if matches!(choice, Choice::Skip) {
            self.skipped += 1;
        } else {
            let stat = fs::metadata(&input.file)?;
            if stat.len() != input.size || stat.modified().ok() != input.modified {
                return Err("The incoming file changed during review. Add it again to review the new version.".into());
            }
            let (mi, _) = read_import(&input.file);
            match choice {
                Choice::New => {
                    add(root, &input.file, &mi)?;
                    self.added += 1;
                }
                Choice::Update(id, uuid) => {
                    if !input.candidates.contains(&(id, uuid.clone())) {
                        return Err("Choose a matching edition.".into());
                    }
                    if update_duplicate_with_status(
                        root,
                        id,
                        &uuid,
                        &input.file,
                        self.replace,
                        mi.cover.as_deref(),
                    )? {
                        self.updated += 1;
                    } else {
                        self.skipped += 1;
                    }
                }
                Choice::Skip => unreachable!(),
            }
        }
        self.pending.pop_front();
        Ok(())
    }
}
impl State {
    pub(crate) fn import(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if let Some(root) = self.root() {
            self.run("Adding books…", move || {
                let batch = Batch::read(&root, files);
                Ok(Update::Duplicates(Library::open(&root)?, batch))
            });
        }
    }
    fn resolve_duplicate(&mut self, choice: Choice) {
        let Some(root) = self.root() else { return };
        let Some(mut batch) = self.duplicate_review.clone() else {
            return;
        };
        self.run("Updating library…", move || {
            if let Err(e) = batch.apply(&root, choice) {
                batch.had_errors = true;
                batch.notes.push(e.to_string());
                batch.skipped += 1;
                batch.pending.pop_front();
            }
            Ok(Update::Duplicates(Library::open(&root)?, batch))
        });
    }
    fn finish_duplicate_review(&mut self) {
        if let Some(mut b) = self.duplicate_review.take() {
            b.skipped += b.pending.len();
            self.set_status(b.summary(), b.status_level());
        }
    }
}

pub fn view(s: &State, batch: &Batch, p: Palette) -> El {
    let ready = !s.busy;
    let Some(input) = batch.pending.front() else {
        return col()
            .key("screen-duplicates")
            .fill(p.surface)
            .w_full()
            .h_full();
    };
    let remaining = batch.pending.len();
    let count_badge = format!(
        "{} to review",
        crate::theme::plural(remaining, "book", "books")
    );

    let bar = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(headline("Book already in your library", p).grow(1.))
        .child(badge(count_badge, BadgeTone::Tertiary, p));

    let author_line = if input.authors.is_empty() {
        "Unknown author".to_string()
    } else {
        input.authors.join(" & ")
    };
    let full_path = input.file.display().to_string();
    let mut content = col().gap(16.).child(
        elevated_card(p)
            .w_full()
            .padding(20.)
            .gap(6.)
            .child(
                heading(&input.title, 19., p)
                    .wrap()
                    .min_w(0.)
                    .wrap_anywhere(),
            )
            .child(muted(author_line, p).min_w(0.).wrap_anywhere())
            .child(
                muted(&full_path, p)
                    .w_full()
                    .min_w(0.)
                    .truncate()
                    .help(&full_path),
            )
            .child(
                row()
                    .gap(8.)
                    .pt(6.)
                    .child(button(
                        "duplicate-skip",
                        "Skip this file",
                        p,
                        ready,
                        |s, _| s.resolve_duplicate(Choice::Skip),
                    ))
                    .child(filled_button(
                        "duplicate-new",
                        "Add as new book",
                        p,
                        ready,
                        |s, _| s.resolve_duplicate(Choice::New),
                    )),
            ),
    );

    if !input.candidates.is_empty() {
        let mut existing = card(p)
            .padding(18.)
            .gap(10.)
            .child(heading("Update an existing edition", 17., p))
            .child(muted(
                "Updating keeps existing library metadata and fills in a missing cover. Replaced files move to the library trash.",
                p,
            ))
            .child(row().child(crate::theme::switch_control(
                "duplicate-replace",
                "Replace existing formats",
                batch.replace,
                p,
                ready,
                |s| {
                    if let Some(b) = s.duplicate_review.as_ref() {
                        let value = !b.replace;
                        s.run("Saving duplicate format preference…", move || {
                            bindery_catalogue::preferences::set_replace_duplicate_formats(value)
                                .map_err(|e| e.to_string())?;
                            Ok(Update::ReplaceDuplicateFormats(value))
                        });
                    }
                },
            )));
        for (id, uuid) in &input.candidates {
            let Some(book) = s
                .library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == *id))
            else {
                continue;
            };
            let id = *id;
            let uuid = uuid.clone();
            let cand_authors = if book.authors.is_empty() {
                "Unknown author".to_owned()
            } else {
                book.authors.join(" & ")
            };
            let mut info = col()
                .grow(1.)
                .min_w(0.)
                .gap(4.)
                .child(title_sm(&book.title, p).truncate())
                .child(muted(cand_authors, p).truncate());
            if !book.formats.is_empty() {
                let mut fmt_badges = row().gap(4.).flex_wrap();
                for fmt in &book.formats {
                    fmt_badges = fmt_badges.child(badge(&fmt.name, BadgeTone::Subtle, p));
                }
                info = info.child(fmt_badges);
            }
            existing = existing.child(
                crate::theme::inset_panel(p).child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(12.)
                        .child(info)
                        .child(tonal_button(
                            &format!("duplicate-update-{id}"),
                            "Update",
                            p,
                            ready,
                            move |s, _| s.resolve_duplicate(Choice::Update(id, uuid.clone())),
                        )),
                ),
            );
        }
        content = content.child(existing);
    }

    if batch.pending.len() > 1 {
        content = content.child(row().child(button(
            "duplicate-stop",
            "Skip remaining duplicates",
            p,
            ready,
            |s, _| s.finish_duplicate_review(),
        )));
    }
    let mut root = col()
        .key("screen-duplicates")
        .fill(p.surface)
        .w_full()
        .h_full()
        .key_layer(|s: &mut State, k, _| {
            if s.busy || s.shortcuts_open || s.popup_menu.is_some() {
                return false;
            }
            if crate::ui::is_plain_escape(k) {
                s.finish_duplicate_review();
                return true;
            }
            false
        })
        .child(top_bar(bar, p))
        .child(crate::theme::scroll_page(
            "duplicates-scroll",
            content,
            880.,
            p,
        ));
    if !s.message.is_empty() {
        root = root.child(
            row()
                .key("duplicates-status")
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.message_level, s.busy, p)),
        );
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_a_duplicate_reports_a_skip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();
        let path = dir.path().join("Shared Title.txt");
        fs::write(&path, "test prose").unwrap();
        let mut batch = Batch::default();
        batch.consider(&root, &path, None).unwrap();
        batch.consider(&root, &path, None).unwrap();
        let (id, uuid) = batch.pending[0].candidates[0].clone();
        batch.apply(&root, Choice::Update(id, uuid)).unwrap();
        assert_eq!((batch.updated, batch.skipped), (0, 1));
        assert!(batch.pending.is_empty());
        assert!(batch.summary().contains("Skipped 1 duplicate"));
    }

    #[test]
    fn skipping_remaining_duplicates_preserves_error_level_and_escape_exits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();
        let path = dir.path().join("Shared Title.txt");
        fs::write(&path, "test prose").unwrap();
        let mut batch = Batch::default();
        batch.consider(&root, &path, None).unwrap();
        batch.consider(&root, &path, None).unwrap();
        batch.had_errors = true;
        batch.notes.push("broken.epub: corrupt archive".into());

        let mut rt = rune::Runtime::new(
            State::default(),
            crate::ui::view,
            (1100., 760.),
            rune::Env::new(false, 1.),
        );
        rt.state.set_library(Library::open(&root).unwrap());
        rt.state.duplicate_review = Some(batch);
        rt.invalidate();
        rt.frame(0.5);
        assert!(rt.find("screen-duplicates").is_some());

        rt.key(rune::Key::Escape.into());
        rt.frame(0.5);
        assert!(rt.state.duplicate_review.is_none());
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
        assert!(rt.state.message.contains("Skipped 1 duplicate"));
    }

    #[test]
    fn batch_read_expands_dropped_folders_and_guards_active_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();

        // Seed an existing book inside the active library.
        let seed = dir.path().join("Existing.txt");
        fs::write(&seed, "already in library").unwrap();
        let seed_id = bindery_catalogue::import_file(&root, &seed).unwrap().0;
        let lib = Library::open(&root).unwrap();
        let existing_in_lib = root
            .join(&lib.books[0].directory)
            .join(format!("{}.txt", lib.books[0].formats[0].stem));
        assert!(existing_in_lib.is_file());
        assert_eq!(lib.books[0].id, seed_id);

        // Dropping a parent folder that contains both new books (.txt + .kfx-zip) and the library
        // imports the external books while skipping the active library and hidden folders.
        let incoming = dir.path().join("Drop");
        let nested = incoming.join("Nested");
        let hidden = incoming.join(".hidden");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&hidden).unwrap();
        fs::write(nested.join("Novel.txt"), "novel prose").unwrap();
        fs::write(nested.join("KindleBook.kfx-zip"), "kfx bundle").unwrap();
        fs::write(hidden.join("Secret.txt"), "hidden").unwrap();

        let batch = Batch::read(&root, vec![incoming, root.clone(), existing_in_lib]);
        assert_eq!(batch.added, 2);
        assert!(batch.had_errors);
        let summary = batch.summary();
        assert!(summary.contains("inside the active library"));
        assert!(summary.contains("Already inside the active library"));
        let reloaded = Library::open(&root).unwrap();
        assert_eq!(reloaded.books.len(), 3);
    }

    #[test]
    fn open_external_files_without_library_and_whitespace_stem_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let blank_stem = dir.path().join("   .txt");
        fs::write(&blank_stem, "untitled").unwrap();
        let (mi, _) = read_import(&blank_stem);
        assert_eq!(mi.title, "Unknown");

        let mut s = State::default();
        s.open_external_files(std::slice::from_ref(&blank_stem));
        assert_eq!(s.message, "Open or create a library before adding books.");
        assert_eq!(s.message_level, crate::theme::StatusLevel::Info);
    }
}
