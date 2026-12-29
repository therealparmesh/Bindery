//! Review same-title imports before changing an existing edition.
use crate::{
    Library, State, Update,
    theme::{self, Palette},
    theme::{
        BadgeTone, badge, button, card, elevated_card, filled_button, heading, headline, muted,
        tonal_button,
    },
};
use bindery_catalogue::{add, add_unless_same_title, read_import, update_duplicate_with_status};
use rune::{El, col, row};
use rune_kit::Toolbar;
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone)]
pub(crate) struct Incoming {
    file: PathBuf,
    title: String,
    authors: Vec<String>,
    candidates: Vec<(i64, String)>,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Default)]
pub(crate) struct Batch {
    pub(crate) pending: VecDeque<Incoming>,
    added: usize,
    updated: usize,
    skipped: usize,
    notes: Vec<String>,
    had_errors: bool,
    pub(crate) replace: bool,
}

enum Choice {
    New,
    Update(i64, String),
    Skip,
}

fn external_file(file: &Path, canonical_root: &Path) -> bindery_catalogue::Result<PathBuf> {
    let path = file.canonicalize()?;
    if path.starts_with(canonical_root) {
        return Err("Already inside the active library.".into());
    }
    Ok(path)
}

fn verified_incoming(
    input: &Incoming,
    root: &Path,
) -> bindery_catalogue::Result<(PathBuf, bindery_catalogue::Import)> {
    let path = external_file(&input.file, &root.canonicalize()?)?;
    let stat = fs::metadata(&path)?;
    if !stat.is_file() || stat.len() != input.size || stat.modified().ok() != input.modified {
        return Err(
            "The incoming file changed during review. Add it again to review the new version."
                .into(),
        );
    }
    let (mi, _) = read_import(&path);
    Ok((path, mi))
}

impl Batch {
    pub(crate) fn read(root: &Path, files: Vec<PathBuf>) -> Self {
        let mut batch = Self {
            replace: bindery_catalogue::preferences::replace_duplicate_formats(),
            ..Default::default()
        };
        let canonical_root = match root.canonicalize() {
            Ok(p) => p,
            Err(e) => {
                batch.had_errors = true;
                batch.notes.push(format!(
                    "Could not verify active library {}: {e}",
                    root.display()
                ));
                return batch;
            }
        };
        let mut expanded = Vec::with_capacity(files.len());
        for path in files {
            if path.is_dir() {
                expanded.extend(crate::collect_folder_books(
                    &path,
                    &canonical_root,
                    &mut batch.notes,
                ));
            } else {
                expanded.push(path);
            }
        }
        batch.had_errors = !batch.notes.is_empty();
        let merge = bindery_catalogue::automerge::AutoMerge::configured();
        let mut seen = std::collections::HashSet::with_capacity(expanded.len());
        for file in expanded {
            let result = external_file(&file, &canonical_root).and_then(|path| {
                if seen.insert(path) {
                    batch.consider(root, &file, merge.as_ref())
                } else {
                    Ok(())
                }
            });
            if let Err(e) = result {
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
        if !stat.is_file() {
            return Err("Choose a regular file to import.".into());
        }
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
    pub(crate) fn status_level(&self) -> crate::theme::StatusLevel {
        if self.had_errors {
            crate::theme::StatusLevel::Error
        } else if self.added == 0 && self.updated == 0 {
            crate::theme::StatusLevel::Info
        } else {
            crate::theme::StatusLevel::Success
        }
    }
    pub(crate) fn summary(&self) -> String {
        let mut msg = if self.added == 0
            && self.updated == 0
            && self.skipped == 0
            && !self.pending.is_empty()
        {
            format!(
                "Review {} before importing.",
                crate::theme::plural(self.pending.len(), "duplicate book", "duplicate books")
            )
        } else {
            format!(
                "Added {}.",
                crate::theme::plural(self.added, "book", "books")
            )
        };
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
        match choice {
            Choice::Skip => self.skipped += 1,
            Choice::New => {
                let (path, mi) = verified_incoming(input, root)?;
                add(root, &path, &mi)?;
                self.added += 1;
            }
            Choice::Update(id, uuid) => {
                let (path, mi) = verified_incoming(input, root)?;
                if !input
                    .candidates
                    .iter()
                    .any(|(cid, cuuid)| *cid == id && *cuuid == uuid)
                {
                    return Err("Choose a matching edition.".into());
                }
                if update_duplicate_with_status(
                    root,
                    id,
                    &uuid,
                    &path,
                    self.replace,
                    mi.cover.as_deref(),
                )? {
                    self.updated += 1;
                } else {
                    self.skipped += 1;
                }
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
        if self.busy || self.duplicate_review.is_some() {
            self.pending_external_files.extend(files);
            self.pending_external_needs_prompt = true;
            return;
        }
        let Some(root) = self.root() else {
            self.set_info("Open or create a library before adding books.");
            return;
        };
        if !self.can_leave_editor() {
            self.pending_external_files.extend(files);
            self.pending_external_needs_prompt = false;
            return;
        }
        self.leave_transient_screens();
        self.close_tools();
        self.close_devices();
        self.run("Adding books…", move || {
            let batch = Batch::read(&root, files);
            if batch.had_errors
                && batch.pending.is_empty()
                && batch.added == 0
                && batch.updated == 0
                && batch.skipped == 0
            {
                return Err(batch.notes.join("\n"));
            }
            Ok(Update::Duplicates(Library::open(&root)?, batch))
        });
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
    pub(crate) fn finish_duplicate_review(&mut self) {
        if let Some(mut b) = self.duplicate_review.take() {
            b.skipped += b.pending.len();
            self.set_status(b.summary(), b.status_level());
        }
    }
}

pub(crate) fn view(s: &State, batch: &Batch, insets: rune::ChromeInsets, p: Palette) -> El {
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

    let bar = Toolbar::new()
        .leading(headline("Book already in your library", p))
        .trailing(badge(count_badge, BadgeTone::Tertiary, p));

    let author_line = theme::display_authors(&input.authors);
    let full_path = input.file.display().to_string();
    let mut content = col().gap(16.).child(
        elevated_card(p)
            .key("duplicate-incoming-card")
            .w_full()
            .gap(8.)
            .child(
                heading(&input.title, 20., p)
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
                    .pt(8.)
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

    let resolved_candidates: Vec<(&crate::Book, String)> = input
        .candidates
        .iter()
        .filter_map(|(id, uuid)| {
            s.library
                .as_ref()
                .and_then(|lib| lib.books.iter().find(|b| b.id == *id))
                .map(|book| (book, uuid.clone()))
        })
        .collect();
    if !resolved_candidates.is_empty() {
        let kit = theme::kit_ref(p);
        let mut existing = card(p)
            .key("duplicate-existing-card")
            .child(heading("Update an existing edition", 18., p))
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
        for (book, uuid) in resolved_candidates {
            let id = book.id;
            let cand_authors = theme::display_authors(&book.authors);
            let title_display = book.title.clone();
            let authors_display = cand_authors.clone();
            let formats: Vec<String> = book.formats.iter().map(|f| f.name.clone()).collect();
            let mut desc = cand_authors;
            if !formats.is_empty() {
                if !desc.is_empty() {
                    desc.push_str(" — ");
                }
                desc.push_str(&formats.join(", "));
            }
            let row_item = rune_kit::ListRow::new(&book.title)
                .key(format!("duplicate-candidate-{id}"))
                .title_with(move |font, ink| {
                    let mut body = col()
                        .w_full()
                        .min_w(0.)
                        .gap(4.)
                        .child(
                            rune::text(title_display)
                                .font(font)
                                .color(ink)
                                .truncate()
                                .w_full(),
                        )
                        .child(muted(authors_display, p).truncate().w_full());
                    if !formats.is_empty() {
                        let mut fmt_badges = row().w_full().gap(4.).flex_wrap();
                        for fmt in &formats {
                            fmt_badges = fmt_badges.child(badge(fmt, BadgeTone::Subtle, p));
                        }
                        body = body.child(fmt_badges);
                    }
                    body
                })
                .trailing(tonal_button(
                    &format!("duplicate-update-{id}"),
                    "Update",
                    p,
                    ready,
                    move |s, _| s.resolve_duplicate(Choice::Update(id, uuid.clone())),
                ));
            existing = existing.child(
                row_item
                    .build(kit)
                    .description(desc)
                    .padding(12.)
                    .radius(10.)
                    .fill(p.surface_container),
            );
        }
        content = content.child(existing);
    }

    if batch.pending.len() > 1 {
        content = content.child(row().key("duplicate-stop-row").child(button(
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
        .on_escape(|s: &mut State, _| {
            if !s.busy {
                s.finish_duplicate_review();
            }
        })
        .child(theme::top_bar_toolbar(bar, insets, p))
        .child(crate::theme::scroll_page(
            "duplicates-scroll",
            content,
            960.,
            p,
        ));
    if let Some(footer) = crate::ui::status_banner_footer(s, "duplicates-status", 20., p) {
        root = root.child(footer);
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

    #[cfg(unix)]
    #[test]
    fn duplicate_review_rechecks_a_file_moved_into_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();
        let path = dir.path().join("Example.txt");
        fs::write(&path, "same file").unwrap();
        bindery_catalogue::import_file(&root, &path).unwrap();
        let mut batch = Batch::default();
        batch.consider(&root, &path, None).unwrap();

        // Moving the file preserves both its size and modification time.
        let moved = root.join("Moved.txt");
        fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        let err = batch.apply(&root, Choice::New).unwrap_err();
        assert!(err.to_string().contains("inside the active library"));
        assert_eq!(Library::open(&root).unwrap().books.len(), 1);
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

        let mut rt = crate::tests::test_runtime((1100., 760.));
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
        let parent = dir.path().join("Workspace");
        let root = parent.join("Library");
        fs::create_dir_all(&parent).unwrap();
        bindery_catalogue::create(&root).unwrap();

        // Seed an existing book inside the active library from outside `parent`.
        let seed = dir.path().join("Existing.txt");
        fs::write(&seed, "already in library").unwrap();
        let seed_id = bindery_catalogue::import_file(&root, &seed).unwrap().0;
        let lib = Library::open(&root).unwrap();
        let existing_in_lib = root
            .join(&lib.books[0].directory)
            .join(format!("{}.txt", lib.books[0].formats[0].stem));
        assert!(existing_in_lib.is_file());
        assert_eq!(lib.books[0].id, seed_id);

        // Dropping a parent folder that truly contains both new books (.txt + .kfx-zip) and the
        // active `Library` directory imports only external books while skipping the active library
        // and hidden folders. Direct library root and in-library file drops are also rejected.
        let nested = parent.join("Nested");
        let hidden = parent.join(".hidden");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&hidden).unwrap();
        fs::write(nested.join("Novel.txt"), "novel prose").unwrap();
        fs::write(nested.join("KindleBook.kfx-zip"), "kfx bundle").unwrap();
        fs::write(hidden.join("Secret.txt"), "hidden").unwrap();

        let batch = Batch::read(&root, vec![parent, root.clone(), existing_in_lib]);
        assert_eq!(batch.added, 2);
        assert!(
            batch.pending.is_empty(),
            "in-library book must not be re-scanned as a duplicate when dropping parent folder"
        );
        assert!(batch.had_errors);
        let summary = batch.summary();
        assert!(summary.contains("inside the active library"));
        assert!(summary.contains("Already inside the active library"));
        let reloaded = Library::open(&root).unwrap();
        assert_eq!(reloaded.books.len(), 3);
    }

    #[test]
    fn batch_read_deduplicates_overlapping_folder_subfolder_and_file_selections() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();

        let drop_dir = dir.path().join("Drop");
        let nested = drop_dir.join("Nested");
        fs::create_dir_all(&nested).unwrap();
        let novel = nested.join("Novel.txt");
        let other = drop_dir.join("Other.txt");
        fs::write(&novel, "novel prose").unwrap();
        fs::write(&other, "other prose").unwrap();
        fs::write(drop_dir.join("._Other.txt"), "Finder resource fork").unwrap();
        fs::write(nested.join("._Novel.epub"), "orphaned resource fork").unwrap();

        let batch = Batch::read(&root, vec![drop_dir, nested, novel.clone(), novel]);
        assert_eq!(batch.added, 2);
        assert!(batch.pending.is_empty());
        assert!(!batch.had_errors);
        assert_eq!(Library::open(&root).unwrap().books.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn folder_import_and_batch_read_guard_symlinks_cycles_and_dedup_targets() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();

        let seed = dir.path().join("Existing.txt");
        fs::write(&seed, "already in library").unwrap();
        bindery_catalogue::import_file(&root, &seed).unwrap();
        let lib = Library::open(&root).unwrap();
        let existing_in_lib = root
            .join(&lib.books[0].directory)
            .join(format!("{}.txt", lib.books[0].formats[0].stem));

        let drop_dir = dir.path().join("Drop");
        fs::create_dir(&drop_dir).unwrap();
        let real_book = drop_dir.join("Real.txt");
        fs::write(&real_book, "real external book").unwrap();

        // Symlinks inside the dropped folder: to active library, to in-library file, and a cycle.
        symlink(&root, drop_dir.join("lib_link")).unwrap();
        symlink(&existing_in_lib, drop_dir.join("lib_file_link.txt")).unwrap();
        symlink(&drop_dir, drop_dir.join("cycle_link")).unwrap();

        let mut errors = Vec::new();
        let found =
            crate::collect_folder_books(&drop_dir, &root.canonicalize().unwrap(), &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(found, vec![real_book.clone()]);

        // Direct symlinks outside the folder pointing at the active library, an in-library file,
        // and the same external book target.
        let link_to_lib = dir.path().join("LinkToLibrary");
        let link_to_lib_file = dir.path().join("LinkToLibBook.txt");
        let link_to_real = dir.path().join("LinkToReal.txt");
        symlink(&root, &link_to_lib).unwrap();
        symlink(&existing_in_lib, &link_to_lib_file).unwrap();
        symlink(&real_book, &link_to_real).unwrap();

        let batch = Batch::read(
            &root,
            vec![drop_dir, link_to_real, link_to_lib, link_to_lib_file],
        );
        assert_eq!(
            batch.added, 1,
            "symlink + target must deduplicate and import Real.txt only once"
        );
        assert!(batch.pending.is_empty());
        assert!(batch.had_errors);
        let summary = batch.summary();
        assert!(summary.contains("inside the active library"));
        assert!(summary.contains("Already inside the active library"));
        assert_eq!(Library::open(&root).unwrap().books.len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn collect_folder_books_skips_windows_junctions() {
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Library");
        bindery_catalogue::create(&root).unwrap();
        let drop_dir = dir.path().join("Drop");
        let target_dir = dir.path().join("Target");
        fs::create_dir(&drop_dir).unwrap();
        fs::create_dir(&target_dir).unwrap();
        let real = drop_dir.join("Real.txt");
        fs::write(&real, "real book").unwrap();
        fs::write(target_dir.join("ViaJunction.txt"), "junction book").unwrap();

        let junction = drop_dir.join("Junction");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target_dir)
            .status()
            .unwrap();
        assert!(status.success());

        let mut errors = Vec::new();
        let found =
            crate::collect_folder_books(&drop_dir, &root.canonicalize().unwrap(), &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(found, vec![real]);
    }

    #[test]
    fn nonexistent_library_root_fails_closed_in_folder_import_and_batch_read() {
        let dir = tempfile::tempdir().unwrap();
        let missing_lib = dir.path().join("MissingLibrary");
        let drop_dir = dir.path().join("Drop");
        fs::create_dir(&drop_dir).unwrap();
        let book = drop_dir.join("Book.txt");
        fs::write(&book, "book text").unwrap();

        let batch = Batch::read(&missing_lib, vec![drop_dir, book]);
        assert!(batch.had_errors);
        assert_eq!(batch.added, 0);
        assert!(batch.pending.is_empty());
        assert!(
            batch.summary().contains("Could not verify active library"),
            "Batch::read must fail closed when root cannot be canonicalized: {}",
            batch.summary()
        );
    }

    #[test]
    fn open_external_files_without_library_and_whitespace_stem_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let blank_stem = dir.path().join("   .txt");
        fs::write(&blank_stem, "untitled").unwrap();
        let (mi, _) = read_import(&blank_stem);
        assert_eq!(mi.title, "Unknown");

        let mut s = State::default();
        s.import(vec![blank_stem]);
        assert_eq!(s.message, "Open or create a library before adding books.");
        assert_eq!(s.message_level, crate::theme::StatusLevel::Info);
    }
}
