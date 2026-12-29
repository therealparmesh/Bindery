//! Targeted Sony firmware catalogue updates. Retain unrelated rows, playlists and position data.
use crate::{
    DeviceBook, TransferBook, covers,
    folder::Storage,
    kindle::{subdir, write_at},
};
use bindery_formats::xml::{Document, Node};
use rusqlite::{OpenFlags, OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

const MEDIA: &str = "database/cache/media.xml";
const CARD: &str = "Sony Reader/database/cache.xml";
const CARD_TEMPLATE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<cache xmlns=\"http://www.kinoma.com/FskCache/1\"></cache>";
const EXT_TEMPLATE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<cacheExt xmlns=\"http://www.sony.com/xmlns/product/prs/device/1\"></cacheExt>";

mod collections;
mod index;
mod volumes;
pub(crate) use collections::{Incoming, Plan, plan};
pub(crate) use volumes::coordinate_ids;
fn author(metadata: &Value, settings: &Value, t1: bool) -> String {
    let authors = &metadata["authors"];
    if settings["use_author_sort"].as_bool() == Some(true) {
        if let Some(sort) = metadata["author_sort"].as_str().filter(|s| !s.is_empty()) {
            return sort.into();
        }
        let names = crate::device_db::author_names(authors)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        return bindery_catalogue::default_author_sort(&names);
    }
    if t1 && settings["extra_customization"][4].as_bool() == Some(true) {
        return crate::device_db::author_names(authors)
            .next()
            .unwrap_or("Unknown")
            .into();
    }
    crate::device_db::formatted_authors(authors)
}

pub(super) struct Artwork {
    dir: PathBuf,
    title: String,
    authors: String,
}
impl Artwork {
    fn new(dir: &Path, meta: &Value) -> Self {
        Self {
            dir: dir.into(),
            title: meta["title"].as_str().unwrap_or("Unknown").to_owned(),
            authors: crate::device_db::author_names(&meta["authors"])
                .collect::<Vec<_>>()
                .join(" & "),
        }
    }

    fn thumbnail(&self, opts: &Value, width: u32, height: u32) -> Option<covers::Thumbnail> {
        let width = (!opts[3].as_bool().unwrap_or(true)).then_some(width);
        covers::library_thumbnail(&self.dir, &self.title, &self.authors, width, height, 75)
    }
}

pub(crate) const BOOK_REFS: &[&str] = &[
    "collections",
    "annotation",
    "bookmark",
    "current_position",
    "freehand",
    "history",
    "layout_cache",
    "preference",
];

pub(crate) fn t1(
    root: &Path,
    rel: &Path,
    storage: Storage,
    book: &TransferBook,
    settings: &Value,
    plan: &Plan,
) -> io::Result<()> {
    let store = if storage == Storage::Main { 0i64 } else { 1 };
    let file =
        crate::folder::verify_no_symlinks_within(root, &root.join("Sony_Reader/database/books.db"))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::Other {
                    io::Error::other("Sony database points outside the selected reader")
                } else {
                    e
                }
            })?;
    let mut db = crate::folder::open_sqlite(&file, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(io::Error::other)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    index::repair(&tx, store).map_err(io::Error::other)?;
    let lpath = rel.to_string_lossy().replace('\\', "/");
    let title = book.metadata["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let author = author(&book.metadata, settings, true);
    let modified = chrono::DateTime::<chrono::Utc>::from(root.join(rel).metadata()?.modified()?)
        .timestamp_millis()
        .checked_add(plan.time_offset)
        .ok_or_else(|| io::Error::other("Sony modification date is out of range"))?;
    let size = book.metadata["size"].as_i64().unwrap_or(0);
    let existing = tx
        .query_row("SELECT _id FROM books WHERE file_path=?", [&lpath], |r| {
            r.get::<_, i64>(0)
        })
        .optional()
        .map_err(io::Error::other)?;
    let first_id = if storage == Storage::Main {
        1
    } else {
        4_294_967_297i64
    };
    let id = if let Some(id) = existing {
        tx.execute(
            "UPDATE books SET title=?,author=?,modified_date=?,file_size=? WHERE _id=?",
            params![title, author, modified, size, id],
        )
        .map_err(io::Error::other)?;
        id
    } else {
        let id = index::next_sql_id(&tx, "books", first_id).map_err(io::Error::other)?;
        tx.execute("INSERT INTO books (_id,title,author,source_id,added_date,modified_date,file_path,file_name,file_size,mime_type,corrupted,prevent_delete) VALUES(?,?,?,?,?,?,?,?,?,?,0,0)",params![id,title,author,store,chrono::Utc::now().timestamp_millis(),modified,lpath,rel.file_name().unwrap().to_string_lossy(),size,book.metadata["mime"].as_str()]).map_err(io::Error::other)?;
        id
    };
    index::sql(&tx, plan, store).map_err(io::Error::other)?;
    let opts = &settings["extra_customization"];
    // A direct upload has its own cover hook for existing records.
    let upload = existing.is_some() || opts[1].as_bool().unwrap_or(true);
    if upload && let Some(dir) = book.file.parent() {
        t1_cover(root, &tx, id, &Artwork::new(dir, &book.metadata), opts)?;
    }
    tx.commit().map_err(io::Error::other)
}

fn t1_cover(
    root: &Path,
    tx: &rusqlite::Connection,
    id: i64,
    art: &Artwork,
    opts: &Value,
) -> io::Result<()> {
    if let Some(cover) = art.thumbnail(opts, 108, 144) {
        let sub = format!("Sony_Reader/database/cache/books/{id}/thumbnail");
        let dir = subdir(root, Path::new(&sub), true)?.unwrap();
        write_at(&dir.join("main_thumbnail.jpg"), &cover.jpeg)?;
        tx.execute(
            "UPDATE books SET thumbnail=? WHERE _id=?",
            params![format!("{sub}/main_thumbnail.jpg"), id],
        )
        .map_err(io::Error::other)?;
    }
    Ok(())
}

use bindery_formats::escape_xml_text as xml_escape;
fn xml_path(root: &Path, rel: &str, create_dirs: bool) -> io::Result<PathBuf> {
    let rel = Path::new(rel);
    let parent = rel.parent().unwrap();
    let dir = subdir(root, parent, create_dirs)?.unwrap_or_else(|| root.join(parent));
    let path = dir.join(rel.file_name().unwrap());
    if path
        .symlink_metadata()
        .is_ok_and(|m| !m.file_type().is_file())
    {
        return Err(io::Error::other("Unexpected Sony cache file"));
    }
    Ok(path)
}
fn source(root: &Path, storage: Storage) -> io::Result<(PathBuf, String)> {
    let path = xml_path(
        root,
        if storage == Storage::Main {
            MEDIA
        } else {
            CARD
        },
        false,
    )?;
    match fs::read_to_string(&path) {
        Ok(s) => Ok((path, s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && storage != Storage::Main => {
            Ok((path, CARD_TEMPLATE.into()))
        }
        Err(e) => Err(e),
    }
}
fn is_firmware_node(n: Node<'_, '_>) -> bool {
    n.is_element()
        && matches!(
            n.tag_name().namespace(),
            None | Some(
                "http://www.kinoma.com/FskCache/1"
                    | "http://www.sony.com/xmlns/product/prs/device/1"
            )
        )
}
fn firmware_named(n: &Node<'_, '_>, name: &str) -> bool {
    is_firmware_node(*n) && n.tag_name().name() == name
}
fn records<'a>(doc: &'a Document<'a>, storage: Storage) -> io::Result<Node<'a, 'a>> {
    if storage != Storage::Main {
        return Ok(doc.root_element());
    }
    doc.descendants()
        .find(|n| firmware_named(n, "records"))
        .ok_or_else(|| io::Error::other("Sony media.xml lacks records"))
}
const SONY_DATE: &str = "%a, %d %b %Y %H:%M:%S GMT";

// Firmware labels local wall time as GMT on some models. Follow the existing
// records, preferring local time on a tie or when the reader writes a tz field.
#[derive(Default)]
pub(crate) struct XmlClock {
    utc_votes: i64,
    tz_field: bool,
}

impl XmlClock {
    fn date(&self, time: chrono::DateTime<chrono::Utc>) -> String {
        if self.tz_field || self.utc_votes <= 0 {
            time.with_timezone(&chrono::Local)
                .format(SONY_DATE)
                .to_string()
        } else {
            time.format(SONY_DATE).to_string()
        }
    }
}

pub(crate) fn xml_inventory(
    root: &Path,
    storage: Storage,
) -> io::Result<(Vec<DeviceBook>, XmlClock)> {
    let mut clock = XmlClock::default();
    let (_, raw) = source(root, storage)?;
    let doc = Document::parse(&raw).map_err(io::Error::other)?;
    let records = records(&doc, storage)?;
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for playlist in records.children().filter(|n| firmware_named(n, "playlist")) {
        for item in playlist.children().filter(|n| firmware_named(n, "item")) {
            if let (Some(id), Some(name)) = (item.attribute("id"), playlist.attribute("title")) {
                groups.entry(id.into()).or_default().push(name.into());
            }
        }
    }
    let canon_root = root.canonicalize()?;
    let mut books = Vec::new();
    for text in records.children().filter(|n| firmware_named(n, "text")) {
        let Some(path) = text.attribute("path") else {
            continue;
        };
        if Path::new(path).is_absolute() {
            continue;
        }
        let Ok(file) =
            crate::folder::verify_no_symlinks_within(&canon_root, &canon_root.join(path))
        else {
            continue;
        };
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        clock.tz_field |= text.has_attribute("tz");
        if !clock.tz_field
            && let (Some(date), Ok(mtime)) = (text.attribute("date"), meta.modified())
        {
            let stamp = chrono::DateTime::<chrono::Utc>::from(mtime);
            if date == stamp.format(SONY_DATE).to_string() {
                clock.utc_votes += 1;
            } else if date
                == stamp
                    .with_timezone(&chrono::Local)
                    .format(SONY_DATE)
                    .to_string()
            {
                clock.utc_votes -= 1;
            }
        }
        books.push(DeviceBook {
            uuid: None,
            application_id: None,
            kobo: None,
            path: path.into(),
            title: text.attribute("title").unwrap_or("Unknown").into(),
            authors: bindery_formats::split_authors(text.attribute("author").unwrap_or("Unknown")),
            collections: groups
                .remove(text.attribute("id").unwrap_or_default())
                .unwrap_or_default(),
        });
    }
    Ok((books, clock))
}
type Edits = Vec<(Range<usize>, String)>;
fn qname<'a>(src: &'a str, node: Node<'_, '_>) -> &'a str {
    let src = &src[node.range().start + 1..];
    &src[..src
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(src.len())]
}
fn set_attr(raw: &str, edits: &mut Edits, node: Node<'_, '_>, key: &str, value: &str) {
    let value = xml_escape(value);
    if let Some(at) = node.attribute_node(key) {
        edits.push((at.range_value(), value))
    } else {
        let pos = node.range().start + 1 + qname(raw, node).len();
        edits.push((pos..pos, format!(" {key}=\"{value}\"")));
    }
}
fn append(raw: &str, edits: &mut Edits, node: Node<'_, '_>, body: String) -> io::Result<()> {
    if body.is_empty() {
        return Ok(());
    }
    let range = node.range();
    let content = &raw[range.clone()];
    if content.ends_with("/>") {
        let name = qname(raw, node);
        edits.push((range.end - 2..range.end, format!(">{body}</{name}>")));
    } else {
        let pos = range.start
            + content
                .rfind("</")
                .ok_or_else(|| io::Error::other("Malformed Sony XML record"))?;
        edits.push((pos..pos, body));
    }
    Ok(())
}
fn finish(mut src: String, mut edits: Edits) -> io::Result<String> {
    edits.sort_by_key(|e| (std::cmp::Reverse(e.0.start), std::cmp::Reverse(e.0.end)));
    for (range, text) in edits {
        src.replace_range(range, &text)
    }
    Document::parse(&src).map_err(io::Error::other)?;
    Ok(src)
}

fn insert_before_playlists(
    raw: &str,
    edits: &mut Edits,
    parent: Node<'_, '_>,
    texts: String,
    mut playlists: String,
) -> io::Result<()> {
    if !texts.is_empty() {
        if let Some(first_playlist) = parent.children().find(|n| firmware_named(n, "playlist")) {
            let pos = first_playlist.range().start;
            edits.push((pos..pos, texts));
        } else {
            playlists.insert_str(0, &texts);
        }
    }
    append(raw, edits, parent, playlists)
}
fn next_id(doc: &Document<'_>) -> u64 {
    let max = doc
        .descendants()
        .filter_map(|n| n.attribute("id").and_then(|s| s.parse::<u64>().ok()))
        .max()
        .unwrap_or(1);
    max.saturating_add(1).max(
        doc.root_element()
            .attribute("nextID")
            .and_then(|s| s.parse().ok())
            .unwrap_or(2),
    )
}
fn reserve(n: &mut u64) -> io::Result<u64> {
    let prev = *n;
    *n = n
        .checked_add(1)
        .ok_or_else(|| io::Error::other("Sony ID counter is full"))?;
    Ok(prev)
}

fn lock_main(root: &Path, main: Option<&Path>) -> io::Result<Option<fs::File>> {
    Ok(if let Some(main) = main {
        if main == root {
            return Err(io::Error::other("Choose distinct main and card volumes"));
        }
        Some(crate::folder::device_lock(main)?)
    } else {
        None
    })
}
fn xml_namespace(parent: Node<'_, '_>) -> String {
    let ns = parent
        .children()
        .filter(|n| n.is_element() && is_firmware_node(*n))
        .find_map(|n| n.tag_name().namespace())
        .or(parent.tag_name().namespace())
        .unwrap_or("http://www.kinoma.com/FskCache/1");
    xml_escape(ns)
}

fn source_id_for(
    parent: Node<'_, '_>,
    storage: Storage,
    main_default: u64,
    next: &mut u64,
) -> io::Result<u64> {
    if storage == Storage::Main {
        Ok(main_default)
    } else if let Some(id) = parent
        .children()
        .find_map(|n| n.attribute("sourceid").and_then(|s| s.parse::<u64>().ok()))
    {
        Ok(id)
    } else {
        reserve(next)
    }
}

struct XmlVolume {
    target: PathBuf,
    raw: String,
    _main_lock: Option<std::fs::File>,
    master: Option<(PathBuf, String)>,
}

fn open_xml_volume(
    root: &Path,
    main: Option<&Path>,
    storage: Storage,
    require_main: bool,
) -> io::Result<XmlVolume> {
    let (target, raw) = source(root, storage)?;
    let main = if storage == Storage::Main {
        None
    } else if require_main {
        Some(
            main.ok_or_else(|| {
                io::Error::other("Select the Sony main volume to allocate storage-card record IDs")
            })?
            .canonicalize()?,
        )
    } else {
        main.map(fs::canonicalize).transpose()?
    };
    let main_lock = lock_main(root, main.as_deref())?;
    let master = main
        .as_deref()
        .map(|p| source(p, Storage::Main))
        .transpose()?;
    Ok(XmlVolume {
        target,
        raw,
        _main_lock: main_lock,
        master,
    })
}

fn max_xml_next_id(doc: &Document<'_>, master: Option<&(PathBuf, String)>) -> io::Result<u64> {
    let mut next = next_id(doc);
    if let Some((_, raw)) = master {
        next = next.max(next_id(&Document::parse(raw).map_err(io::Error::other)?));
    }
    Ok(next)
}

fn render_master_next_id(master: (PathBuf, String), next: u64) -> io::Result<(PathBuf, String)> {
    let (path, raw) = master;
    let doc = Document::parse(&raw).map_err(io::Error::other)?;
    let mut bump = Edits::new();
    set_attr(
        &raw,
        &mut bump,
        doc.root_element(),
        "nextID",
        &next.to_string(),
    );
    Ok((path, finish(raw, bump)?))
}

pub(crate) fn xml_send(
    root: &Path,
    main: Option<&Path>,
    rel: &Path,
    storage: Storage,
    book: &TransferBook,
    settings: &Value,
    plan: &Plan,
) -> io::Result<()> {
    let vol = open_xml_volume(root, main, storage, true)?;
    let doc = Document::parse(&vol.raw).map_err(io::Error::other)?;
    let parent = records(&doc, storage)?;
    let mut next = max_xml_next_id(&doc, vol.master.as_ref())?;
    let raw = &vol.raw;
    let ns = xml_namespace(parent);
    let path = rel.to_string_lossy().replace('\\', "/");
    let existing = parent
        .children()
        .find(|n| firmware_named(n, "text") && n.attribute("path") == Some(&path));
    let sid = source_id_for(parent, storage, 1, &mut next)?;
    let id = if let Some(node) = existing {
        node.attribute("id")
            .ok_or_else(|| io::Error::other("Sony book lacks a record ID"))?
            .to_string()
    } else {
        reserve(&mut next)?.to_string()
    };
    let title = book.metadata["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let author = author(&book.metadata, settings, false);
    let date = plan
        .clock
        .date(root.join(rel).metadata()?.modified()?.into());
    let size = book.metadata["size"]
        .as_u64()
        .unwrap_or_default()
        .to_string();
    let mime = if matches!(book.format.as_str(), "lrf" | "lrx") {
        "application/x-sony-bbeb"
    } else {
        book.metadata["mime"]
            .as_str()
            .unwrap_or("application/octet-stream")
    };
    let sort = book.metadata["title_sort"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| bindery_catalogue::title_sort(title));
    let mut attrs = vec![
        ("title", title),
        ("titleSorter", &sort),
        ("author", &author),
        ("mime", mime),
        ("size", &size),
        ("date", &date),
    ];
    if plan.clock.tz_field {
        attrs.push(("tz", "0"));
    }
    let mut edits = Edits::new();
    let mut added_texts = String::new();
    if let Some(node) = existing {
        for (k, v) in attrs {
            set_attr(raw, &mut edits, node, k, v)
        }
    } else {
        added_texts = index::text_record(&ns, &id, sid, &path, &attrs);
    }
    let mut lists = index::Xml {
        raw,
        parent,
        ns: &ns,
        source: if storage == Storage::Main { 0 } else { sid },
        next: &mut next,
    };
    let (extra_texts, extra_playlists) = lists.reconcile(plan, Some((&path, &id)), &mut edits)?;
    added_texts.push_str(&extra_texts);
    insert_before_playlists(raw, &mut edits, parent, added_texts, extra_playlists)?;
    let master_bump = if let Some(master) = vol.master {
        Some(render_master_next_id(master, next)?)
    } else {
        set_attr(
            raw,
            &mut edits,
            doc.root_element(),
            "nextID",
            &next.to_string(),
        );
        None
    };
    let xml = finish(vol.raw, edits)?;
    let opts = &settings["extra_customization"];
    let cover = book
        .file
        .parent()
        .filter(|_| opts[1] == true || opts[2] == true)
        .map(|dir| Artwork::new(dir, &book.metadata));
    xml_extensions(
        root,
        storage,
        opts,
        plan,
        cover.iter().map(|art| (path.as_str(), art)),
    )?;
    if storage != Storage::Main {
        subdir(root, Path::new(CARD).parent().unwrap(), true)?;
    }
    if let Some((path, master_xml)) = master_bump {
        write_at(&path, master_xml.as_bytes())?;
    }
    write_at(&vol.target, xml.as_bytes())
}

// Batch reconnect updates so cacheExt.xml is parsed and written once per volume.
fn xml_extensions<'a>(
    root: &Path,
    storage: Storage,
    opts: &Value,
    plan: &Plan,
    books: impl IntoIterator<Item = (&'a str, &'a Artwork)>,
) -> io::Result<()> {
    let mut entries: BTreeMap<_, _> = books
        .into_iter()
        .map(|(path, art)| (path, Some(art)))
        .collect();
    for path in plan.periodicals.keys() {
        entries.entry(path.as_str()).or_default();
    }
    let (base, cache) = if storage == Storage::Main {
        ("database/thumbnail", "database/cache/cacheExt.xml")
    } else {
        ("Sony Reader/thumbnail", "Sony Reader/database/cacheExt.xml")
    };
    let ext = xml_path(root, cache, true)?;
    // Calibre initializes the extension cache even for books without artwork.
    if entries.is_empty() {
        if !ext.try_exists()? {
            write_at(&ext, EXT_TEMPLATE.as_bytes())?;
        }
        return Ok(());
    }
    let raw = match fs::read_to_string(&ext) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => EXT_TEMPLATE.into(),
        Err(e) => return Err(e),
    };
    let doc = Document::parse(&raw).map_err(io::Error::other)?;
    let existing: BTreeMap<_, _> = doc
        .descendants()
        .filter_map(|n| Some((n.attribute("path")?, n)))
        .collect();
    let mut edits = Edits::new();
    let mut new = String::new();
    for (path, art) in entries {
        let mut thumbnail = String::new();
        if let Some(t) = art.and_then(|art| art.thumbnail(opts, 168, 217)) {
            let target = subdir(root, &Path::new(base).join(path), true)?
                .ok_or_else(|| io::Error::other("Missing Sony thumbnail folder"))?;
            write_at(&target.join("main_thumbnail.jpg"), &t.jpeg)?;
            thumbnail = format!(
                r#"<thumbnail width="{}" height="{}">main_thumbnail.jpg</thumbnail>"#,
                t.width, t.height
            );
        }
        if let Some(&node) = existing.get(path) {
            // Keep firmware metadata on resend, including its periodical fields.
            if !thumbnail.is_empty() {
                if let Some(old) = node.children().find(|n| n.has_tag_name("thumbnail")) {
                    edits.push((old.range(), thumbnail));
                } else {
                    append(&raw, &mut edits, node, thumbnail)?;
                }
            }
            continue;
        }
        let mut attrs = String::new();
        if let Some((name, date)) = plan.periodicals.get(path) {
            attrs = format!(
                r#" conformsTo="http://xmlns.sony.net/e-book/prs/periodicals/1.0/newspaper/1.0" description="" periodicalName="{}" publicationDate="{}""#,
                xml_escape(name),
                date.to_utc().format(SONY_DATE)
            );
        } else if thumbnail.is_empty() {
            continue;
        }
        new.push_str(&format!(
            r#"<text path="{}"{attrs}>{thumbnail}</text>"#,
            xml_escape(path)
        ));
    }
    append(&raw, &mut edits, doc.root_element(), new)?;
    if !edits.is_empty() {
        write_at(&ext, finish(raw, edits)?.as_bytes())?;
    }
    Ok(())
}

pub(crate) fn xml_removal(
    root: &Path,
    storage: Storage,
    path: &str,
) -> io::Result<crate::model_removal::Plan> {
    let mut plan = crate::model_removal::Plan::default();
    let (file, raw) = source(root, storage)?;
    let doc = Document::parse(&raw).map_err(io::Error::other)?;
    let records = records(&doc, storage)?;
    let matching = records
        .children()
        .filter(|n| firmware_named(n, "text") && n.attribute("path") == Some(path))
        .collect::<Vec<_>>();
    if matching.len() > 1 {
        return Err(io::Error::other("Ambiguous Sony book record"));
    }
    if let Some(book) = matching.first() {
        let id = book
            .attribute("id")
            .ok_or_else(|| io::Error::other("Sony book has no record ID"))?;
        let mut edits = vec![(book.range(), String::new())];
        for group in records.children().filter(|n| firmware_named(n, "playlist")) {
            let items = group
                .children()
                .filter(|n| n.is_element())
                .collect::<Vec<_>>();
            let matches = items
                .iter()
                .filter(|n| firmware_named(n, "item") && n.attribute("id") == Some(id))
                .collect::<Vec<_>>();
            if matches.is_empty() {
                continue;
            }
            if matches.len() == items.len() {
                edits.push((group.range(), String::new()));
            } else {
                for m in matches {
                    edits.push((m.range(), String::new()));
                }
            }
        }
        plan.rewrites.push((file, finish(raw, edits)?));
    }
    let (thumb, extension) = if storage == Storage::Main {
        ("database/thumbnail", "database/cache/cacheExt.xml")
    } else {
        ("Sony Reader/thumbnail", "Sony Reader/database/cacheExt.xml")
    };
    let ext = xml_path(root, extension, false)?;
    if ext.try_exists()? {
        let raw = fs::read_to_string(&ext)?;
        let doc = Document::parse(&raw).map_err(io::Error::other)?;
        let edits = doc
            .root_element()
            .children()
            .filter(|n| firmware_named(n, "text") && n.attribute("path") == Some(path))
            .map(|n| (n.range(), String::new()))
            .collect::<Edits>();
        if !edits.is_empty() {
            plan.rewrites.push((ext, finish(raw, edits)?));
        }
    }
    plan.files
        .push(root.join(thumb).join(path).join("main_thumbnail.jpg"));
    Ok(plan)
}

fn reconnect_xml(
    root: &Path,
    profile: &crate::folder::Profile,
    storage: Storage,
    plan: &Plan,
) -> io::Result<()> {
    let vol = open_xml_volume(root, profile.main_storage.as_deref(), storage, false)?;
    let doc = Document::parse(&vol.raw).map_err(io::Error::other)?;
    let parent = records(&doc, storage)?;
    let mut next = max_xml_next_id(&doc, vol.master.as_ref())?;
    let before = next;
    let raw = &vol.raw;
    let ns = xml_namespace(parent);
    let sid = source_id_for(parent, storage, 0, &mut next)?;
    let mut edits = Edits::new();
    let mut lists = index::Xml {
        raw,
        parent,
        ns: &ns,
        source: sid,
        next: &mut next,
    };
    let (extra_texts, extra_playlists) = lists.reconcile(plan, None, &mut edits)?;
    insert_before_playlists(raw, &mut edits, parent, extra_texts, extra_playlists)?;
    if !edits.is_empty() {
        let master_bump = if next != before {
            if storage == Storage::Main {
                set_attr(
                    raw,
                    &mut edits,
                    doc.root_element(),
                    "nextID",
                    &next.to_string(),
                );
                None
            } else {
                let master = vol.master.ok_or_else(|| {
                    io::Error::other(
                        "Select the Sony main volume to allocate storage-card record IDs",
                    )
                })?;
                Some(render_master_next_id(master, next)?)
            }
        } else {
            None
        };
        let xml = finish(vol.raw, edits)?;
        if storage != Storage::Main {
            subdir(root, Path::new(CARD).parent().unwrap(), true)?;
        }
        if let Some((path, master_xml)) = master_bump {
            write_at(&path, master_xml.as_bytes())?;
        }
        write_at(&vol.target, xml.as_bytes())?;
    }
    Ok(())
}

pub(crate) fn reconnect(
    root: &Path,
    profile: &crate::folder::Profile,
    storage: Storage,
    library: Option<&Path>,
) -> io::Result<()> {
    sync_inner(root, profile, storage, library, None)
}

pub(crate) fn sync_updated_metadata(
    root: &Path,
    profile: &crate::folder::Profile,
    storage: Storage,
    library: &Path,
    updated_paths: &std::collections::BTreeSet<String>,
    updated_records: &[Value],
) -> io::Result<()> {
    sync_inner(
        root,
        profile,
        storage,
        Some(library),
        Some((updated_paths, updated_records)),
    )
}

fn sync_inner(
    root: &Path,
    profile: &crate::folder::Profile,
    storage: Storage,
    library: Option<&Path>,
    force_updates: Option<(&std::collections::BTreeSet<String>, &[Value])>,
) -> io::Result<()> {
    let cache = root.join(&profile.cache);
    let _lock = crate::folder::device_lock(root)?;
    let mut rows = match crate::folder::read_device_json::<Vec<Value>>(root, &profile.cache, None) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(()),
        result => result?,
    };
    if rows.is_empty() {
        return Ok(());
    }
    let previous = rows.clone();
    let settings =
        crate::folder::config_file(&format!("device_drivers_{}.py.json", profile.config))?;
    let target = match force_updates {
        Some((paths, records)) => collections::SyncTarget::Updated { paths, records },
        None => collections::SyncTarget::Reconnect,
    };
    let plan = collections::plan_for(
        root, profile, storage, &settings, library, &mut rows, target,
    )?;
    if profile.config == "PRST1" {
        let path = crate::folder::verify_no_symlinks_within(
            root,
            &root.join("Sony_Reader/database/books.db"),
        )
        .map_err(|e| {
            if e.kind() == io::ErrorKind::Other {
                io::Error::other("Sony database points outside the reader")
            } else {
                e
            }
        })?;
        let mut db = crate::folder::open_sqlite(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(io::Error::other)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        let store = i64::from(storage != Storage::Main);
        index::repair(&tx, store).map_err(io::Error::other)?;
        index::sql(&tx, &plan, store).map_err(io::Error::other)?;
        for (path, dir) in &plan.covers {
            if let Some(id) = tx
                .query_row("SELECT _id FROM books WHERE file_path=?", [path], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(io::Error::other)?
            {
                t1_cover(root, &tx, id, dir, &settings["extra_customization"])?;
            }
        }
        tx.commit().map_err(io::Error::other)?;
    } else {
        reconnect_xml(root, profile, storage, &plan)?;
        xml_extensions(
            root,
            storage,
            &settings["extra_customization"],
            &plan,
            plan.covers.iter().map(|(path, art)| (path.as_str(), art)),
        )?;
    }
    if let Some((updated_paths, updated_records)) = force_updates {
        let by_path: BTreeMap<String, &Value> = updated_records
            .iter()
            .filter_map(|rec| {
                let path = crate::normalize_lpath(rec["lpath"].as_str()?);
                updated_paths.contains(&path).then_some((path, rec))
            })
            .collect();
        for row in &mut rows {
            let Some(lpath) = row["lpath"].as_str() else {
                continue;
            };
            let norm = crate::normalize_lpath(lpath);
            let Some(updated) = by_path.get(&norm) else {
                continue;
            };
            if let (Some(dst), Some(src)) = (row.as_object_mut(), updated.as_object()) {
                for (k, v) in src {
                    if !matches!(k.as_str(), "device_collections" | "_rune_sony_collections") {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    if previous != rows {
        crate::folder::save_json(&cache, &rows)?;
    }
    crate::diag::record(
        "sony",
        "reconnect_ok",
        format_args!(
            "driver={} storage={storage:?} collections={} titles={} covers={}",
            profile.config,
            plan.order.len(),
            plan.titles.len(),
            plan.covers.len(),
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_author_modes_match_calibre() {
        let mut metadata = serde_json::json!({"authors":["A & Co", "Ada North"]});
        let first_author = serde_json::json!({"extra_customization":["",true,false,true,true]});
        assert_eq!(author(&metadata, &first_author, true), "A & Co");
        assert_eq!(
            author(&metadata, &first_author, false),
            "A && Co & Ada North"
        );
        let sorted = serde_json::json!({"use_author_sort":true});
        metadata["authors"] = serde_json::json!(["Ada North"]);
        for t1 in [false, true] {
            metadata["author_sort"] = serde_json::json!("");
            assert_eq!(
                author(&metadata, &sorted, t1),
                bindery_catalogue::default_author_sort(&["Ada North".into()])
            );
            metadata["author_sort"] = serde_json::json!("Override");
            assert_eq!(author(&metadata, &sorted, t1), "Override");
        }
    }

    #[test]
    fn sony_t1_single_author_skips_empty_entries() {
        let first_author = serde_json::json!({"extra_customization":["",true,false,true,true]});
        assert_eq!(
            author(
                &serde_json::json!({"authors": ["", "Ada North"]}),
                &first_author,
                true
            ),
            "Ada North"
        );
        assert_eq!(
            author(&serde_json::json!({"authors": [""]}), &first_author, true),
            "Unknown"
        );
        assert_eq!(
            author(&serde_json::json!({"authors": []}), &first_author, true),
            "Unknown"
        );
        assert_eq!(
            author(
                &serde_json::json!({"authors": [null, "Strunk & White", "Ada"]}),
                &first_author,
                true
            ),
            "Strunk & White"
        );
    }

    #[test]
    fn prs505_periodical_cache_does_not_require_cover_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("database/cache")).unwrap();
        fs::write(root.join(MEDIA), r#"<cache><records/></cache>"#).unwrap();
        let profile = crate::DRIVERS
            .iter()
            .filter_map(|d| d.profile.as_ref())
            .find(|p| p.config == "PRS505")
            .unwrap();
        let file = root.join("paper.epub");
        fs::write(&file, b"issue").unwrap();
        let book = TransferBook {
            file,
            format: "epub".into(),
            metadata: serde_json::json!({"title":"A & B [Friday]", "authors":["A & Co","Ada"], "tags":["News","History"],
                "pubdate":"2026-04-03T01:05:06+02:00", "lpath":"paper.epub", "size":5}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let mut cache = vec![];
        for _ in 0..2 {
            let plan = plan(
                &root,
                profile,
                Storage::Main,
                &Value::Null,
                None,
                &mut cache,
                Incoming {
                    cached: &book.metadata,
                    library: &book.metadata,
                    device_db: &book.metadata,
                },
            )
            .unwrap();
            xml_send(
                &root,
                None,
                Path::new("paper.epub"),
                Storage::Main,
                &book,
                &Value::Null,
                &plan,
            )
            .unwrap();
        }
        let records = xml_inventory(&root, Storage::Main).unwrap().0;
        assert_eq!(records[0].authors, ["A & Co", "Ada"]);
        let raw = fs::read_to_string(root.join("database/cache/cacheExt.xml")).unwrap();
        let doc = Document::parse(&raw).unwrap();
        let mut records = doc.descendants().filter(|n| firmware_named(n, "text"));
        let issue = records.next().unwrap();
        assert!(records.next().is_none());
        assert_eq!(issue.attribute("path"), Some("paper.epub"));
        assert_eq!(
            issue.attribute("conformsTo"),
            Some("http://xmlns.sony.net/e-book/prs/periodicals/1.0/newspaper/1.0")
        );
        assert_eq!(issue.attribute("description"), Some(""));
        assert_eq!(issue.attribute("periodicalName"), Some("A & B"));
        assert_eq!(
            issue.attribute("publicationDate"),
            Some("Thu, 02 Apr 2026 23:05:06 GMT")
        );
        assert!(!root.join("database/thumbnail").exists());
    }

    #[test]
    fn reconnect_xml_reserves_distinct_sourceid_and_playlist_id_on_card() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Main");
        let card = dir.path().join("Card");
        fs::create_dir_all(main.join("database/cache")).unwrap();
        fs::create_dir_all(card.join("Sony Reader/database")).unwrap();
        fs::write(
            main.join("database/cache/media.xml"),
            r#"<cache xmlns="http://www.kinoma.com/FskCache/1" nextID="10"><records/></cache>"#,
        )
        .unwrap();
        // Storage card cache.xml has a book record without a `sourceid` attribute yet.
        fs::write(
            card.join("Sony Reader/database/cache.xml"),
            r#"<cache xmlns="http://www.kinoma.com/FskCache/1"><text id="5" path="book.epub" title="Book" author="Auth"/></cache>"#,
        )
        .unwrap();

        let mut profile = crate::DRIVERS
            .iter()
            .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "PRS505"))
            .unwrap()
            .profile
            .clone()
            .unwrap();
        profile.main_storage = Some(main.clone());

        let mut plan = Plan::default();
        plan.order.insert("SciFi".into(), vec!["book.epub".into()]);
        reconnect_xml(&card, &profile, Storage::CardA, &plan).unwrap();

        let raw = fs::read_to_string(card.join("Sony Reader/database/cache.xml")).unwrap();
        let doc = Document::parse(&raw).unwrap();
        let playlist = doc
            .descendants()
            .find(|n| n.tag_name().name() == "playlist" && n.attribute("title") == Some("SciFi"))
            .expect("SciFi playlist created");
        let uuid = playlist.attribute("uuid").unwrap();
        assert_eq!(uuid, uuid.to_ascii_uppercase());
        assert_eq!(
            uuid.split('-').map(str::len).collect::<Vec<_>>(),
            [12, 4, 4, 12]
        );
        assert_eq!(
            uuid::Uuid::parse_str(&uuid.replace('-', ""))
                .unwrap()
                .get_version_num(),
            4
        );
        let pid: u64 = playlist.attribute("id").unwrap().parse().unwrap();
        let sid: u64 = playlist.attribute("sourceid").unwrap().parse().unwrap();
        assert_ne!(pid, sid, "playlist id and sourceid must not collide");
        assert_eq!(sid, 10);
        assert_eq!(pid, 11);

        let master_raw = fs::read_to_string(main.join("database/cache/media.xml")).unwrap();
        let master_doc = Document::parse(&master_raw).unwrap();
        assert_eq!(master_doc.root_element().attribute("nextID"), Some("12"));
    }

    #[test]
    fn reconnect_xml_creates_missing_card_database_dir() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Main");
        let card = dir.path().join("Card");
        fs::create_dir_all(main.join("database/cache")).unwrap();
        fs::create_dir_all(&card).unwrap();
        fs::write(
            main.join("database/cache/media.xml"),
            r#"<cache xmlns="http://www.kinoma.com/FskCache/1" nextID="10"><records/></cache>"#,
        )
        .unwrap();

        let mut profile = crate::DRIVERS
            .iter()
            .find(|d| d.profile.as_ref().is_some_and(|p| p.config == "PRS505"))
            .unwrap()
            .profile
            .clone()
            .unwrap();
        profile.main_storage = Some(main.clone());

        let mut plan = Plan::default();
        plan.titles.insert(
            "book.epub".into(),
            collections::FirmwareBook {
                title: "Recovered".into(),
                author: "Ada".into(),
                sort: "Recovered".into(),
                size: 123,
                modified: 1_700_000_000_000,
            },
        );
        plan.order.insert("SciFi".into(), vec!["book.epub".into()]);

        assert!(!card.join("Sony Reader/database").exists());
        reconnect_xml(&card, &profile, Storage::CardA, &plan).unwrap();

        let raw = fs::read_to_string(card.join("Sony Reader/database/cache.xml")).unwrap();
        let doc = Document::parse(&raw).unwrap();
        let text = doc
            .descendants()
            .find(|n| n.tag_name().name() == "text" && n.attribute("path") == Some("book.epub"))
            .expect("recovered text record created");
        assert_eq!(text.attribute("sourceid"), Some("10"));
        assert_eq!(text.attribute("id"), Some("11"));
        assert_eq!(text.attribute("title"), Some("Recovered"));
        assert_eq!(text.attribute("author"), Some("Ada"));

        let playlist = doc
            .descendants()
            .find(|n| n.tag_name().name() == "playlist" && n.attribute("title") == Some("SciFi"))
            .expect("SciFi playlist created");
        assert_eq!(playlist.attribute("sourceid"), Some("10"));
        assert_eq!(playlist.attribute("id"), Some("12"));
        assert!(
            playlist
                .children()
                .any(|n| n.tag_name().name() == "item" && n.attribute("id") == Some("11"))
        );

        let master_raw = fs::read_to_string(main.join("database/cache/media.xml")).unwrap();
        let master_doc = Document::parse(&master_raw).unwrap();
        assert_eq!(master_doc.root_element().attribute("nextID"), Some("13"));
    }

    #[test]
    fn reconnect_tolerates_empty_whitespace_and_corrupt_cache_and_rejects_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Sony");
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "PRST1"))
            .unwrap();
        let cache = root.join(&profile.cache);

        for content in [b"".as_slice(), b"  \t\r\n ", b"{corrupt json"] {
            fs::write(&cache, content).unwrap();
            reconnect(&root, profile, Storage::Main, None).unwrap();
        }

        #[cfg(unix)]
        {
            fs::remove_file(&cache).unwrap();
            let outside = tmp.path().join("outside.calibre");
            fs::write(&outside, b"[]").unwrap();
            std::os::unix::fs::symlink(&outside, &cache).unwrap();
            assert!(reconnect(&root, profile, Storage::Main, None).is_err());

            // Internal symlink to books.db must also be rejected.
            fs::remove_file(&cache).unwrap();
            fs::write(&cache, br#"[{"lpath":"book.epub","title":"Book"}]"#).unwrap();
            fs::create_dir_all(root.join("Sony_Reader/database")).unwrap();
            let real_db = root.join("real.db");
            rusqlite::Connection::open(&real_db).unwrap();
            std::os::unix::fs::symlink(&real_db, root.join("Sony_Reader/database/books.db"))
                .unwrap();
            assert!(reconnect(&root, profile, Storage::Main, None).is_err());
        }
    }
}
