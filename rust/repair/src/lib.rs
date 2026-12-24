//! Native port of the upstream Ebook Metadata Repair plugin.
#![forbid(unsafe_code)]
mod casefold;
mod covers;
pub mod decision;
pub mod edition;
mod plan;
use bindery_providers::repair::Batch;
pub use bindery_providers::repair::Edition;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
pub trait Sources {
    fn lookup(&mut self, store: &str, key: &str, by_isbn: bool) -> Result<Vec<Edition>, String>;
    fn download(&mut self, url: &str, limit: usize) -> Result<Vec<u8>, String>;
}
impl Sources for Batch {
    fn lookup(&mut self, s: &str, k: &str, b: bool) -> Result<Vec<Edition>, String> {
        Batch::lookup(self, s, k, b)
    }
    fn download(&mut self, u: &str, l: usize) -> Result<Vec<u8>, String> {
        Batch::download(self, u, l)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Merge,
    Wipe,
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
#[derive(Debug, PartialEq)]
struct Snapshot {
    fields: Value,
    files: BTreeMap<String, (u64, SystemTime)>,
    cover_digest: Vec<u8>,
}
fn capture(fields: Value, dir: &Path) -> Result<(Snapshot, Vec<u8>), String> {
    let mut files = BTreeMap::new();
    let formats = plan::strings(&fields["formats"])
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut cover = vec![];
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "cover.jpg"
            && !p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| formats.contains(&s.to_ascii_lowercase()))
        {
            continue;
        }
        if !entry.file_type().map_err(err)?.is_file() {
            return Err(format!("Unexpected library file type for {name}"));
        }
        if name == "cover.jpg" {
            cover = fs::read(&p).map_err(err)?;
        } else {
            let meta = entry.metadata().map_err(err)?;
            files.insert(name, (meta.len(), meta.modified().map_err(err)?));
        }
    }
    Ok((
        Snapshot {
            fields,
            files,
            cover_digest: Sha256::digest(&cover).to_vec(),
        },
        cover,
    ))
}
#[derive(Debug)]
pub struct Preview {
    pub id: i64,
    pub title: String,
    pub changes: plan::Fields,
    pub notes: Vec<String>,
    pub replacement: Option<Vec<u8>>,
    pub skipped: Option<String>,
    root: PathBuf,
    original: Option<Snapshot>,
}
impl Preview {
    pub fn actionable(&self) -> bool {
        self.skipped.is_none() && (!self.changes.is_empty() || self.replacement.is_some())
    }
    pub fn descriptions(&self) -> Vec<String> {
        let mut values = self
            .changes
            .iter()
            .map(|(k, v)| {
                let before = self
                    .original
                    .as_ref()
                    .map(|s| plan::previous(&s.fields, k))
                    .unwrap_or_default();
                let after = if k == "identifiers" && v.starts_with('{') {
                    serde_json::from_str::<BTreeMap<String, String>>(v)
                        .map(|m| {
                            m.into_iter()
                                .map(|(ik, iv)| format!("{ik}:{iv}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_else(|_| v.clone())
                } else {
                    v.clone()
                };
                format!(
                    "{}: {} → {}",
                    k.replace('_', " "),
                    if before.is_empty() {
                        "(empty)"
                    } else {
                        &before
                    },
                    if after.is_empty() { "(empty)" } else { &after }
                )
            })
            .collect::<Vec<_>>();
        if self.replacement.is_some() {
            values.push("Replace the library cover".into());
        }
        values
    }
    pub fn apply(&self, root: &Path) -> Result<bool, String> {
        if !self.actionable() {
            return Ok(false);
        }
        if self.root != root.canonicalize().map_err(err)? {
            return Err("Library changed during lookup; skipped".into());
        }
        let expected = self.original.as_ref().ok_or("Missing original snapshot")?;
        bindery_catalogue::edit_checked(
            root,
            self.id,
            &self.changes,
            self.replacement.as_deref().map(Some),
            |fields, dir| {
                let (state, _) = capture(fields.clone(), dir)?;
                if state != *expected {
                    return Err("book changed during lookup; skipped".into());
                }
                Ok(())
            },
        )
        .map_err(err)?;
        Ok(true)
    }
}
fn prepare(
    root: &Path,
    book: &bindery_catalogue::library::Book,
    preview: &mut Preview,
    mode: Mode,
    stop: &AtomicBool,
    sources: &mut impl Sources,
    decider: Option<&mut (dyn decision::Decider + '_)>,
) -> Result<(), String> {
    let fields = bindery_catalogue::metadata(root, book.id).map_err(err)?;
    let folder = book.directory.clone();
    if !folder
        .components()
        .all(|p| matches!(p, std::path::Component::Normal(_)))
    {
        return Err("Invalid book directory".into());
    }
    let directory = root.join(folder).canonicalize().map_err(err)?;
    if !directory.starts_with(root) {
        return Err("Book directory lies outside the library".into());
    }
    let (origin, cover) = capture(fields, &directory)?;
    let mut evidence = edition::Evidence::default();
    // Prefer the original evidence sources in their established order. Additional
    // formats contribute only when the shared reader finds an edition identifier.
    const PRIMARY: [&str; 5] = ["EPUB", "KEPUB", "AZW3", "AZW", "MOBI"];
    let priority = |name: &str| PRIMARY.iter().position(|f| name.eq_ignore_ascii_case(f));
    let mut formats = book.formats.iter().collect::<Vec<_>>();
    formats.sort_by_key(|f| priority(&f.name).unwrap_or(PRIMARY.len()));
    for f in formats {
        if stop.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let format = &f.name;
        let primary = priority(format).is_some();
        let result = book
            .file(root, f)
            .map_err(err)
            .and_then(|path| edition::read(&path));
        let e = match result {
            Ok(e) if !primary && e.isbns.is_empty() && e.asins.is_empty() => continue,
            Ok(e) => e,
            Err(error) if primary => return Err(error),
            Err(error) => {
                preview
                    .notes
                    .push(format!("Skipped {format} metadata: {error}"));
                continue;
            }
        };
        if !plan::identity(&e.title, &e.authors, &evidence.title, &evidence.authors) {
            return Err(format!("{format} conflicts with another library format"));
        }
        if edition::known(&e.title)
            && (!edition::known(&evidence.title)
                || e.title.chars().count() > evidence.title.chars().count())
        {
            evidence.title = e.title;
        }
        if !evidence.authors.iter().any(|v| edition::known(v)) {
            evidence.authors = e.authors;
        }
        evidence.labelled.extend(e.labelled);
        evidence.isbns.extend(e.isbns);
        evidence.asins.extend(e.asins);
        if evidence.cover.is_empty() {
            evidence.cover = e.cover;
        }
    }
    evidence.add_ids(
        &origin.fields["identifiers"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect(),
    );
    let (mut changes, rows) = plan::fields(
        &origin.fields,
        &evidence,
        mode == Mode::Wipe,
        stop,
        &mut preview.notes,
        sources,
        decider,
    )?;
    let authors = changes
        .get("authors")
        .map(|s| bindery_catalogue::split_authors(s))
        .unwrap_or_else(|| plan::strings(&origin.fields["authors"]));
    let author_sort = bindery_catalogue::sort_authors(root, &authors).map_err(err)?;
    if plan::previous(&origin.fields, "author_sort") != author_sort {
        changes.insert("author_sort".into(), author_sort);
    }
    let artwork = covers::choose(
        cover,
        evidence.cover,
        &rows,
        stop,
        &mut preview.notes,
        sources,
    );
    if stop.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    preview.original = Some(origin);
    preview.changes = changes;
    preview.replacement = artwork;
    Ok(())
}
pub fn preview_with_decider(
    root: &Path,
    ids: &[i64],
    mode: Mode,
    stop: &AtomicBool,
    sources: &mut impl Sources,
    mut decider: Option<&mut dyn decision::Decider>,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<Vec<Preview>, String> {
    let root = root.canonicalize().map_err(err)?;
    let lib = bindery_catalogue::library::Library::open(&root)?;
    let mut seen = BTreeSet::new();
    let unique: Vec<i64> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    let total = unique.len();
    let mut results = vec![];
    for (idx, id) in unique.into_iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let book = lib.books.iter().find(|b| b.id == id);
        let mut p = Preview {
            id,
            title: book
                .map(|b| b.title.clone())
                .unwrap_or_else(|| format!("Book {id}")),
            changes: BTreeMap::new(),
            replacement: None,
            notes: vec![],
            skipped: None,
            root: root.clone(),
            original: None,
        };
        if let Err(e) = book
            .ok_or_else(|| "book was removed".to_owned())
            .and_then(|b| {
                prepare(
                    &root,
                    b,
                    &mut p,
                    mode,
                    stop,
                    sources,
                    decider
                        .as_mut()
                        .map(|d| &mut **d as &mut dyn decision::Decider),
                )
            })
        {
            p.skipped = Some(e);
        }
        results.push(p);
        on_progress(idx + 1, total);
    }
    Ok(results)
}
pub fn preview_with_progress(
    root: &Path,
    ids: &[i64],
    mode: Mode,
    stop: &AtomicBool,
    sources: &mut impl Sources,
    on_progress: impl FnMut(usize, usize),
) -> Result<Vec<Preview>, String> {
    preview_with_decider(root, ids, mode, stop, sources, None, on_progress)
}
pub fn preview_with(
    root: &Path,
    ids: &[i64],
    mode: Mode,
    stop: &AtomicBool,
    sources: &mut impl Sources,
) -> Result<Vec<Preview>, String> {
    preview_with_progress(root, ids, mode, stop, sources, |_, _| {})
}
pub fn preview_progress(
    root: &Path,
    ids: &[i64],
    mode: Mode,
    stop: &AtomicBool,
    on_progress: impl FnMut(usize, usize),
) -> Result<Vec<Preview>, String> {
    let (mut local, load_note) = match decision::LocalDecider::load_if_installed() {
        Ok(model) => (model, None),
        Err(e) => (
            None,
            Some(format!(
                "Local decision model unavailable ({e}); used store precedence"
            )),
        ),
    };
    let decider = local.as_mut().map(|m| m as &mut dyn decision::Decider);
    let mut results = preview_with_decider(
        root,
        ids,
        mode,
        stop,
        &mut Batch::default(),
        decider,
        on_progress,
    )?;
    if let Some(note) = load_note {
        for p in &mut results {
            p.notes.insert(0, note.clone());
        }
    }
    Ok(results)
}
pub fn preview(
    root: &Path,
    ids: &[i64],
    mode: Mode,
    stop: &AtomicBool,
) -> Result<Vec<Preview>, String> {
    preview_progress(root, ids, mode, stop, |_, _| {})
}
