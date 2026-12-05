//! Review same-title imports before changing an existing edition.
use crate::{
    Result, State, Update,
    library::Library,
    ui::{button, heading, muted},
};
use calibre_catalogue::{add, add_unless_same_title, read_import, update_duplicate};
use rune::{El, ScrollSpec, col, tok::Theme};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub struct Incoming {
    file: PathBuf,
    title: String,
    authors: Vec<String>,
    candidates: Vec<(i64, String)>,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Default)]
pub struct Batch {
    pub pending: VecDeque<Incoming>,
    added: usize,
    updated: usize,
    skipped: usize,
    notes: Vec<String>,
    replace: bool,
}

pub enum Choice {
    New,
    Update(i64, String),
    Skip,
}

impl Batch {
    pub fn read(root: &Path, files: Vec<PathBuf>) -> Result<Self> {
        let mut batch = Self {
            replace: calibre_catalogue::preferences::replace_duplicate_formats(),
            ..Default::default()
        };
        let merge = calibre_catalogue::automerge::AutoMerge::configured();
        for file in files {
            if let Err(e) = batch.consider(root, &file, merge.as_ref()) {
                batch.notes.push(format!("{}: {e}", file.display()));
            }
        }
        Ok(batch)
    }
    fn consider(
        &mut self,
        root: &Path,
        file: &Path,
        merge: Option<&calibre_catalogue::automerge::AutoMerge>,
    ) -> calibre_catalogue::Result<()> {
        let stat = fs::metadata(file)?;
        let (mi, warning) = read_import(file);
        if let Some(warning) = warning {
            self.notes.push(warning);
        }
        if let Some(merge) = merge {
            let (added, updated) = merge.import(root, file, &mi)?;
            self.added += added;
            self.updated += updated;
        } else if add_unless_same_title(root, file, &mi)?.is_some() {
            self.added += 1;
        } else {
            let candidates = calibre_catalogue::same_title_editions(root, &mi.title)?;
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
    pub fn summary(&self) -> String {
        let mut msg = format!("Added {} books.", self.added);
        if self.updated != 0 {
            msg.push_str(&format!(" Updated {} existing books.", self.updated));
        }
        if self.skipped != 0 {
            msg.push_str(&format!(" Skipped {} duplicates.", self.skipped));
        }
        for note in &self.notes {
            msg.push('\n');
            msg.push_str(note);
        }
        msg
    }
    fn apply(&mut self, root: &Path, choice: Choice) -> calibre_catalogue::Result<()> {
        let input = self.pending.front().ok_or("No duplicate selected")?;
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
                        return Err("Choose a matching edition".into());
                    }
                    update_duplicate(
                        root,
                        id,
                        &uuid,
                        &input.file,
                        self.replace,
                        mi.cover.as_deref(),
                    )?;
                    self.updated += 1;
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
                let batch = Batch::read(&root, files)?;
                Ok(Update::Duplicates(Library::open(&root)?, batch))
            });
        }
    }
    fn resolve_duplicate(&mut self, choice: Choice) {
        let Some(root) = self.root() else { return };
        let Some(mut batch) = self.duplicate_review.take() else {
            return;
        };
        self.run("Updating library…", move || {
            if let Err(e) = batch.apply(&root, choice) {
                batch.notes.push(e.to_string());
                batch.skipped += 1;
                batch.pending.pop_front();
            }
            Ok(Update::Duplicates(Library::open(&root)?, batch))
        });
    }
}

pub fn view(s: &State, batch: &Batch, t: Theme) -> El {
    let ready = !s.busy;
    let input = &batch.pending[0];
    let mut page = col()
        .fill(t.bg)
        .w_full()
        .h_full()
        .padding(20.)
        .grow(1.)
        .min_h(0.)
        .gap(10.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(heading("Duplicate found", 26., t))
        .child(heading(&input.title, 19., t))
        .child(muted(
            format!("{} · {}", input.authors.join(" & "), input.file.display()),
            t,
        ))
        .child(button(
            "duplicate-new",
            "Add as a new book",
            t,
            ready,
            |s, _| s.resolve_duplicate(Choice::New),
        ))
        .child(button(
            "duplicate-skip",
            "Skip this file",
            t,
            ready,
            |s, _| s.resolve_duplicate(Choice::Skip),
        ));
    if !input.candidates.is_empty() {
        page=page.child(heading("Update an existing edition",18.,t))
            .child(muted("Updating keeps the library metadata and fills in a missing cover. Replaced formats can be restored in Library tools.",t))
            .child(button("duplicate-replace",if batch.replace {"Replace existing formats: on"}else{"Replace existing formats: off"},t,ready,|s,_|{
                if let Some(b)=s.duplicate_review.as_mut() {
                    let value=!b.replace;
                    match calibre_catalogue::preferences::set_replace_duplicate_formats(value) {
                        Ok(())=>b.replace=value,
                        Err(e)=>s.message=e.to_string(),
                    }
                }
            }));
    }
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
        let formats = book
            .formats
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let label = format!(
            "Update #{} · {} · {} · {}",
            id,
            book.title,
            book.authors.join(" & "),
            formats
        );
        page = page.child(button(
            &format!("duplicate-update-{id}"),
            &label,
            t,
            ready,
            move |s, _| s.resolve_duplicate(Choice::Update(id, uuid.clone())),
        ));
    }
    if batch.pending.len() > 1 {
        page = page.child(button(
            "duplicate-stop",
            "Skip remaining duplicates",
            t,
            ready,
            |s, _| {
                if let Some(mut b) = s.duplicate_review.take() {
                    b.skipped += b.pending.len();
                    s.message = b.summary();
                }
            },
        ));
    }
    if !s.message.is_empty() {
        page = page.child(muted(&s.message, t));
    }
    page
}
