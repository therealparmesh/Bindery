//! Draft metadata and staged covers. A lookup or a cover transform never commits a library edit.
use crate::{
    Book, State, Update,
    actions::{self, Result},
    cover, dialog,
    ui::{button, heading, muted, section},
};
use calibre_compat::command;
use rune::{
    El, ScrollSpec, TextEdit, col, el, row, text_input,
    tok::{Theme, type_},
};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const FIELDS: [(&str, &str); 10] = [
    ("title", "Title"),
    ("authors", "Authors (separate with &)"),
    ("series", "Series"),
    ("series_index", "Series number"),
    ("tags", "Tags (comma-separated)"),
    ("publisher", "Publisher"),
    ("identifiers", "Identifiers (isbn:…, amazon:…, google:…)"),
    ("languages", "Languages (comma-separated)"),
    ("rating", "Rating (0–5)"),
    ("comments", "Description"),
];
type Values = BTreeMap<String, String>;

pub(crate) struct Editor {
    original: Values,
    fields: Vec<TextEdit>,
    cover_path: Option<PathBuf>,
    original_cover: Option<PathBuf>,
    preview: Option<rune::Image>,
    crop_box: TextEdit,
    scratch: TempDir,
    generation: usize,
    last_lookup: Option<(LookupQuery, std::time::Instant, Downloaded)>,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LookupQuery {
    title: String,
    authors: String,
    identifiers: String,
    source: Option<&'static str>,
}

#[derive(Clone)]
pub(crate) struct Downloaded {
    values: Values,
    cover: Option<PathBuf>,
}

fn details(root: &Path, book: &Book) -> Result<Values> {
    let sql = |e: rusqlite::Error| e.to_string();
    let db =
        Connection::open_with_flags(root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql)?;
    let (index,publisher,rating,comments): (f64,String,f64,String) = db.query_row(
        "SELECT b.series_index,coalesce(p.name,''),coalesce(r.rating,0)/2.0,coalesce(c.text,'') FROM books b
         LEFT JOIN books_publishers_link lp ON lp.book=b.id LEFT JOIN publishers p ON p.id=lp.publisher
         LEFT JOIN books_ratings_link lr ON lr.book=b.id LEFT JOIN ratings r ON r.id=lr.rating
         LEFT JOIN comments c ON c.book=b.id WHERE b.id=?1", [book.id],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(sql)?;
    let joined = |query| -> Result<String> {
        db.prepare(query)
            .map_err(sql)?
            .query_map([book.id], |r| r.get::<_, String>(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map(|v| v.join(", "))
            .map_err(sql)
    };
    let ids = joined(
        "SELECT type || ':' || val FROM identifiers WHERE book=?1 ORDER BY type COLLATE NOCASE",
    )?;
    let languages = joined(
        "SELECT l.lang_code FROM books_languages_link bl JOIN languages l ON l.id=bl.lang_code WHERE bl.book=?1 ORDER BY bl.item_order,bl.id",
    )?;
    let values = [
        book.title.clone(),
        book.authors
            .iter()
            .map(|author| author.replace('&', "&&"))
            .collect::<Vec<_>>()
            .join(" & "),
        book.series.clone().unwrap_or_default(),
        index.to_string(),
        book.tags.join(", "),
        publisher,
        ids,
        languages,
        rating.to_string(),
        comments,
    ];
    Ok(FIELDS
        .iter()
        .zip(values)
        .map(|((key, _), v)| (key.to_string(), v))
        .collect())
}

impl Editor {
    fn value(&self, key: &str) -> &str {
        FIELDS
            .iter()
            .position(|(k, _)| *k == key)
            .map(|i| self.fields[i].text.as_str())
            .unwrap_or_default()
    }

    fn new(root: &Path, book: &Book, preview: Option<rune::Image>) -> Result<Self> {
        let original = details(root, book)?;
        let fields = FIELDS
            .iter()
            .map(|(k, _)| TextEdit::new(&original[*k]))
            .collect();
        let original_cover = book.cover(root);
        let crop_box = original_cover
            .as_deref()
            .and_then(|path| cover::dimensions(path).ok())
            .map(|(w, h)| format!("0, 0, {w}, {h}"))
            .unwrap_or_default();
        Ok(Self {
            fields,
            original,
            cover_path: original_cover.clone(),
            original_cover,
            preview,
            crop_box: TextEdit::new(crop_box),
            generation: 0,
            last_lookup: None,
            scratch: tempfile::tempdir().map_err(|e| e.to_string())?,
        })
    }

    fn output(&mut self) -> PathBuf {
        self.generation += 1;
        self.scratch
            .path()
            .join(format!("cover-{}.jpg", self.generation))
    }

    fn changes(&self) -> Result<Vec<OsString>> {
        if self.value("title").trim().is_empty() {
            return Err("Enter a book title.".into());
        }
        let mut changes = Vec::new();
        for ((key, _), field) in FIELDS.iter().zip(&self.fields) {
            if self.original[*key] == field.text {
                continue;
            }
            match *key {
                "rating"
                    if !field
                        .text
                        .parse::<f64>()
                        .is_ok_and(|v| (0.0..=5.0).contains(&v)) =>
                {
                    return Err("Enter a rating between 0 and 5.".into());
                }
                "series_index" if !field.text.parse::<f64>().is_ok_and(f64::is_finite) => {
                    return Err("Enter a numeric series number.".into());
                }
                "identifiers"
                    if field
                        .text
                        .split(',')
                        .filter(|s| !s.trim().is_empty())
                        .any(|s| {
                            !s.split_once(':')
                                .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
                        }) =>
                {
                    return Err("Enter identifiers as key:value pairs.".into());
                }
                _ => {}
            }
            changes.push(OsString::from(format!("{key}:{}", field.text)));
        }
        if self.cover_path != self.original_cover {
            let mut arg = OsString::from("cover:");
            if let Some(ref path) = self.cover_path {
                arg.push(path)
            }
            changes.push(arg);
        }
        Ok(changes)
    }
}

fn lookup(query: &LookupQuery, dir: PathBuf) -> Result<Downloaded> {
    let mut fetch = command("fetch-ebook-metadata").map_err(|e| e.to_string())?;
    let image = dir.join("download.jpg");
    // Use the original CLI so identifiers, timeouts, source preferences and cover ranking
    // follow the same code path as a command-line lookup.
    fetch
        .arg("--opf")
        .arg("--cover")
        .arg(&image)
        .arg("--title")
        .arg(&query.title)
        .arg("--authors")
        .arg(&query.authors);
    for id in query
        .identifiers
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        fetch.arg("--identifier").arg(id);
    }
    if let Some(source) = query.source {
        fetch.arg("--allowed-plugin").arg(source);
    }
    let opf = actions::checked(&mut fetch)?;
    let path = dir.join("result.opf");
    std::fs::write(&path, opf).map_err(|e| e.to_string())?;
    let decode = r#"import sys, json
from calibre.ebooks.metadata.opf import get_metadata
from calibre.ebooks.metadata import authors_to_string
with open(sys.argv[1], 'rb') as f: m = get_metadata(f)[0]
data = dict(title=m.title,authors=authors_to_string(m.authors),tags=', '.join(m.tags or ()),series=m.series,publisher=m.publisher,comments=m.comments,languages=', '.join(m.languages or ()),identifiers=', '.join(k+':'+v for k,v in m.identifiers.items()))
if m.series and m.series_index is not None: data['series_index']=str(m.series_index)
print(json.dumps({k:v for k,v in data.items() if v}))"#;
    let json = actions::checked(
        command("calibre-debug")
            .map_err(|e| e.to_string())?
            .arg("-c")
            .arg(decode)
            .arg("--")
            .arg(path),
    )?;
    let values = serde_json::from_str(json.trim()).map_err(|e| e.to_string())?;
    Ok(Downloaded {
        values,
        cover: image.is_file().then_some(image),
    })
}

impl State {
    pub(crate) fn edit(&mut self) {
        if let (Some(root), Some(book)) = (self.root(), self.book()) {
            match Editor::new(&root, book, self.cover.clone()) {
                Ok(editor) => {
                    self.editor = Some(editor);
                    self.message.clear();
                }
                Err(e) => self.message = e,
            }
        }
    }

    fn save_metadata(&mut self) {
        let (Some(root), Some(id), Some(editor)) =
            (self.root(), self.selected, self.editor.as_ref())
        else {
            return;
        };
        let changes = match editor.changes() {
            Ok(v) => v,
            Err(e) => {
                self.message = e;
                return;
            }
        };
        if changes.is_empty() {
            self.editor = None;
            return;
        }
        self.run("Saving metadata and cover…", move || {
            actions::set_fields(&root, id, &changes)?;
            Ok(Update::Catalogue(
                crate::Library::open(&root)?,
                "Metadata and cover saved".into(),
            ))
        });
    }

    fn set_cover_draft(&mut self, path: Option<PathBuf>) {
        if let Some(e) = &mut self.editor {
            if let Some(ref p) = path {
                match cover::dimensions(p) {
                    Ok((w, h)) => e.crop_box = TextEdit::new(format!("0, 0, {w}, {h}")),
                    Err(err) => {
                        self.message = err;
                        return;
                    }
                }
            }
            e.preview = path.as_ref().and_then(|p| {
                self.images
                    .as_ref()
                    .and_then(|cache| Some(cache.load_scaled(std::fs::read(p).ok()?, 300., 2.)))
            });
            e.cover_path = path;
        }
    }

    fn change_cover(&mut self, operation: &str) {
        let Some(e) = &mut self.editor else { return };
        let to = e.output();
        let res = if operation == "generate" {
            cover::generate(e.value("title"), e.value("authors"), &to)
        } else if let Some(ref from) = e.cover_path {
            if operation == "crop" {
                let parsed = e
                    .crop_box
                    .text
                    .split(',')
                    .map(|v| v.trim().parse::<u32>())
                    .collect::<std::result::Result<Vec<_>, _>>();
                match parsed.as_deref() {
                    Ok([x, y, w, h]) => cover::crop(from, &to, *x, *y, *w, *h),
                    _ => Err("Enter x, y, width and height in pixels.".into()),
                }
            } else {
                cover::rotate(from, &to, true)
            }
        } else {
            return;
        };
        match res {
            Ok(()) => self.set_cover_draft(Some(to)),
            Err(e) => self.message = e,
        }
    }

    fn download_metadata(&mut self, source: Option<&'static str>) {
        let Some(e) = &mut self.editor else { return };
        let query = LookupQuery {
            title: e.value("title").to_owned(),
            authors: e.value("authors").to_owned(),
            identifiers: e.value("identifiers").to_owned(),
            source,
        };
        if let Some((previous, when, result)) = &e.last_lookup
            && previous == &query
            && when.elapsed().as_secs() < 120
        {
            let result = result.clone();
            self.apply_lookup(result);
            return;
        }
        let dir = e.output().with_extension("lookup");
        if let Err(err) = std::fs::create_dir(&dir) {
            self.message = err.to_string();
            return;
        }
        self.run("Looking up metadata and cover…", move || {
            let result = lookup(&query, dir)?;
            Ok(Update::Lookup(query, result))
        });
    }

    pub(crate) fn received_lookup(&mut self, query: LookupQuery, result: Downloaded) {
        if let Some(e) = &mut self.editor {
            e.last_lookup = Some((query, std::time::Instant::now(), result.clone()));
        }
        self.apply_lookup(result);
    }

    fn apply_lookup(&mut self, result: Downloaded) {
        let Some(e) = &mut self.editor else { return };
        for ((key, _), field) in FIELDS.iter().zip(&mut e.fields) {
            if let Some(value) = result.values.get(*key) {
                if *key == "identifiers" {
                    let mut ids = BTreeMap::new();
                    for pair in field.text.split(',').chain(value.split(',')) {
                        if let Some((k, v)) = pair.trim().split_once(':') {
                            ids.insert(k.trim().to_lowercase(), v.trim().to_owned());
                        }
                    }
                    *field = TextEdit::new(
                        ids.into_iter()
                            .map(|(k, v)| format!("{k}:{v}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                } else {
                    *field = TextEdit::new(value);
                }
            }
        }
        if let Some(image) = result.cover {
            self.set_cover_draft(Some(image))
        }
        self.message = "Review the downloaded metadata and cover, then save.".into();
    }
}

pub(crate) fn view(s: &State, editor: &Editor, t: Theme) -> El {
    let ready = !s.busy;
    let mut fields = col().grow(1.).min_w(0.).gap(7.);
    for (i, (_, label)) in FIELDS.iter().enumerate() {
        let mut input = text_input(&editor.fields[i], type_::BODY)
            .key(format!("field-{i}"))
            .label(*label)
            .disabled(!ready)
            .color(t.text)
            .w_full()
            .min_h(34.)
            .px(8.)
            .py(5.)
            .radius(4.)
            .fill(t.card)
            .border(1., t.card_border)
            .on_edit(move |s: &mut State| &mut s.editor.as_mut().unwrap().fields[i]);
        if i != 9 {
            input = input.single_line();
        }
        fields = fields.child(section(label, t)).child(input);
    }
    let mut art = col().w(285.).gap(9.).child(heading("Cover", 17., t));
    if let Some(img) = &editor.preview {
        art = art.child(
            el().w_full()
                .h(185.)
                .pixels_fit(img.pixels(), rune::SurfaceFit::Fit),
        );
    } else {
        art = art.child(muted("No cover", t));
    }
    art = art.child(
        row()
            .gap(5.)
            .child(button(
                "replace-cover",
                "Choose image…",
                t,
                ready,
                |_, tx| {
                    tx.open_file(
                        dialog("Choose a book cover")
                            .filter("Cover images", &["jpg", "jpeg", "png", "webp"]),
                        |s: &mut State, answer, _| {
                            if let Some(path) = s.picked(answer) {
                                s.set_cover_draft(Some(path))
                            }
                        },
                    )
                },
            ))
            .child(button("generate-cover", "Generate", t, ready, |s, _| {
                s.change_cover("generate")
            })),
    );
    if editor.cover_path.is_some() {
        art = art
            .child(
                row()
                    .gap(4.)
                    .child(button("rotate", "Rotate right", t, ready, |s, _| {
                        s.change_cover("rotate")
                    }))
                    .child(button("remove-cover", "Remove cover", t, ready, |s, _| {
                        s.set_cover_draft(None)
                    })),
            )
            .child(section("Crop · x, y, width, height (pixels)", t))
            .child(
                row()
                    .gap(4.)
                    .child(
                        text_input(&editor.crop_box, type_::BODY)
                            .key("crop-box")
                            .disabled(!ready)
                            .label("Crop rectangle")
                            .single_line()
                            .grow(1.)
                            .min_w(0.)
                            .h(32.)
                            .px(6.)
                            .fill(t.card)
                            .color(t.text)
                            .on_edit(|s: &mut State| &mut s.editor.as_mut().unwrap().crop_box),
                    )
                    .child(button("crop", "Crop", t, ready, |s, _| {
                        s.change_cover("crop")
                    })),
            );
    }
    art = art
        .child(heading("Download metadata", 16., t))
        .child(
            row()
                .flex_wrap()
                .gap(4.)
                .child(button(
                    "lookup-all",
                    "Configured sources",
                    t,
                    ready,
                    |s, _| s.download_metadata(None),
                ))
                .child(button("lookup-amazon", "Amazon", t, ready, |s, _| {
                    s.download_metadata(Some("Amazon.com"))
                }))
                .child(button("lookup-google", "Google Books", t, ready, |s, _| {
                    s.download_metadata(Some("Google"))
                })),
        )
        .child(button(
            "stores",
            "Search bookstores…",
            t,
            ready,
            |s, _| s.show_bookstores(),
        ));
    let mut root = col()
        .w_full()
        .h_full()
        .padding(20.)
        .gap(12.)
        .fill(t.bg)
        .child(
            row()
                .center_y()
                .gap(8.)
                .child(heading("Edit metadata and cover", 23., t).grow(1.))
                .child(button("cancel", "Cancel", t, ready, |s, _| {
                    s.editor = None;
                    s.message.clear();
                }))
                .child(button("save", "Save changes", t, ready, |s, _| {
                    s.save_metadata()
                })),
        )
        .child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .gap(20.)
                .child(fields.scroll(ScrollSpec {
                    stick_bottom: false,
                }))
                .child(art.scroll(ScrollSpec {
                    stick_bottom: false,
                })),
        );
    if !s.message.is_empty() {
        root = root.child(muted(&s.message, t).max_h(72.).scroll(ScrollSpec {
            stick_bottom: false,
        }));
    }
    root
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod metadata_tests;
