//! Draft metadata and staged covers. A lookup or a cover transform never commits a library edit.
use crate::{
    Book, State, Update,
    actions::{self, Result},
    cover, dialog,
    theme::Palette,
    ui::{
        badge, button, card, danger_button, divider, field_label, filled_button, heading, headline,
        multiline_field, muted, section, status_banner, subtle_divider, text_field, tonal_button,
        top_bar,
    },
};
use rune::{El, ScrollSpec, TextEdit, col, el, row};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const FIELDS: [(&str, &str); 11] = [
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
    ("pubdate", "Publication date"),
];
type Values = BTreeMap<String, String>;

pub(crate) struct Editor {
    book_id: i64,
    original: Values,
    editions: Option<(LookupQuery, Vec<calibre_providers::BookMetadata>)>,
    custom: Vec<(String, String, String, TextEdit)>,
    fields: Vec<TextEdit>,
    cover_path: Option<PathBuf>,
    kindle_editions: Vec<(String, PathBuf)>,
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

#[derive(Clone, Default)]
pub(crate) struct Downloaded {
    choices: Vec<calibre_providers::BookMetadata>,
    preferences: calibre_providers::ApplyPreferences,
    values: Values,
    cover: Option<PathBuf>,
    notices: Vec<String>,
    kindle_editions: Vec<(String, PathBuf)>,
}

fn details(root: &Path, book: &Book) -> Result<Values> {
    let sql = |e: rusqlite::Error| e.to_string();
    let db =
        Connection::open_with_flags(root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sql)?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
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
    let pubdate: Option<String> = db
        .query_row("SELECT pubdate FROM books WHERE id=?", [book.id], |r| {
            r.get(0)
        })
        .map_err(sql)?;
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
        pubdate
            .filter(|s| !s.starts_with("0101-"))
            .unwrap_or_default(),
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
        let custom = calibre_catalogue::custom::editable_fields(root, book.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(key, name, value)| {
                let draft = TextEdit::new(&value);
                (key, name, value, draft)
            })
            .collect();
        Ok(Self {
            book_id: book.id,
            custom,
            fields,
            original,
            editions: None,
            cover_path: original_cover.clone(),
            original_cover,
            kindle_editions: Vec::new(),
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
        for (key, _, original, draft) in &self.custom {
            if original != &draft.text {
                changes.push(OsString::from(format!("{key}:{}", draft.text)));
            }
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

fn provider_query(query: &LookupQuery) -> calibre_providers::Lookup {
    let identifiers = query
        .identifiers
        .split(',')
        .filter_map(|s| s.trim().split_once(':'))
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
        .collect();
    calibre_providers::Lookup {
        title: query.title.clone(),
        authors: query.authors.clone(),
        identifiers,
        sources: query.source.into_iter().map(str::to_owned).collect(),
    }
}

fn comment_html(value: &str) -> String {
    if value.trim_start().starts_with('<') {
        return value.to_string();
    }
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .split("\n\n")
        .map(|p| format!("<p class=\"description\">{}</p>", p.replace('\n', "<br />")))
        .collect::<Vec<_>>()
        .join("\n")
}

fn lookup(query: &LookupQuery, dir: PathBuf) -> Result<Downloaded> {
    let providers = calibre_providers::Providers::new()?;
    let mut editions = providers.desktop_editions(&provider_query(query))?;
    if editions.len() > 1 {
        return Ok(Downloaded {
            choices: editions,
            ..Downloaded::default()
        });
    }
    let Some(book) = editions.pop() else {
        return Err("No results found".into());
    };
    let mut result = stage_download(book, &dir)?;
    result.preferences = providers.desktop_apply_preferences();
    Ok(result)
}

fn stage_download(result: calibre_providers::BookMetadata, dir: &Path) -> Result<Downloaded> {
    let stage_image = |data: &[u8], path: PathBuf| -> Result<PathBuf> {
        let decoded =
            image::load_from_memory(data).map_err(|e| format!("Invalid retailer cover: {e}"))?;
        decoded.to_rgb8().save(&path).map_err(|e| e.to_string())?;
        Ok(path)
    };
    let cover = result
        .cover
        .as_deref()
        .map(|data| stage_image(data, dir.join("download.jpg")))
        .transpose()?;
    let mut kindle_editions = Vec::new();
    for edition in result.kindle_editions {
        let path = stage_image(
            &edition.image,
            dir.join(format!("kindle-{}.jpg", edition.asin)),
        )?;
        let label = format!(
            "{} · {} × {}",
            edition.asin, edition.dimensions.0, edition.dimensions.1
        );
        kindle_editions.push((label, path));
    }
    Ok(Downloaded {
        values: result.values,
        kindle_editions,
        notices: result.notices,
        cover,
        ..Default::default()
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
        let (Some(root), Some(editor)) = (self.root(), self.editor.as_ref()) else {
            return;
        };
        let id = editor.book_id;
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

    fn select_edition(&mut self, index: usize) {
        let Some(e) = &mut self.editor else { return };
        let Some((query, options)) = &e.editions else {
            return;
        };
        let Some(book) = options.get(index).cloned() else {
            return;
        };
        let book_id = e.book_id;
        let query = query.clone();
        let dir = e.output().with_extension("edition");
        if let Err(err) = std::fs::create_dir(&dir) {
            self.message = err.to_string();
            return;
        }
        self.run("Looking up the selected edition’s cover…", move || {
            let providers = calibre_providers::Providers::new()?;
            let book = providers.finish_edition(&provider_query(&query), book, true)?;
            let mut result = stage_download(book, &dir)?;
            result.preferences = providers.desktop_apply_preferences();
            Ok(Update::Lookup(book_id, query, result))
        });
    }

    fn download_metadata(&mut self, source: Option<&'static str>) {
        let Some(e) = &mut self.editor else { return };
        let book_id = e.book_id;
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
            Ok(Update::Lookup(book_id, query, result))
        });
    }

    pub(crate) fn received_lookup(&mut self, book_id: i64, query: LookupQuery, result: Downloaded) {
        let Some(e) = &mut self.editor else { return };
        if e.book_id != book_id {
            return;
        }
        e.last_lookup = Some((query, std::time::Instant::now(), result.clone()));
        self.apply_lookup(result);
    }

    fn apply_lookup(&mut self, result: Downloaded) {
        let Some(e) = &mut self.editor else { return };
        if !result.choices.is_empty() {
            if let Some((query, _, _)) = &e.last_lookup {
                e.editions = Some((query.clone(), result.choices));
            }
            self.message = "Choose an edition to review its metadata and cover.".into();
            return;
        }
        e.editions = None;
        for ((key, _), field) in FIELDS.iter().zip(&mut e.fields) {
            if result.preferences.ignored.contains(*key)
                || (*key == "series_index" && result.preferences.ignored.contains("series"))
            {
                continue;
            }
            if let Some(value) = result.values.get(*key) {
                if *key == "identifiers" {
                    let mut ids = BTreeMap::new();
                    for pair in field.text.split(',').chain(value.split(',')) {
                        if let Some((k, v)) = pair.trim().split_once(':') {
                            let (k, v) = (k.trim(), v.trim());
                            if !k.is_empty() && !v.is_empty() {
                                ids.insert(k.to_lowercase(), v.to_owned());
                            }
                        }
                    }
                    *field = TextEdit::new(
                        ids.into_iter()
                            .map(|(k, v)| format!("{k}:{v}"))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                } else if *key == "tags" && !field.text.is_empty() {
                    let existing: Vec<_> = field
                        .text
                        .split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .collect();
                    let mut combined: Vec<_> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|t| {
                            !existing
                                .iter()
                                .any(|v| v.to_lowercase() == t.to_lowercase())
                        })
                        .collect();
                    combined.extend(existing);
                    *field = TextEdit::new(combined.join(", "));
                } else if *key == "comments"
                    && result.preferences.append_comments
                    && !field.text.is_empty()
                {
                    *field = TextEdit::new(format!(
                        "{}\n\n{}",
                        comment_html(&field.text),
                        comment_html(value)
                    ));
                } else {
                    *field = TextEdit::new(value);
                }
            }
        }
        e.kindle_editions = result.kindle_editions;
        if let Some(image) = result.cover {
            self.set_cover_draft(Some(image))
        }
        self.message = if result.notices.is_empty() {
            "Review the downloaded metadata and cover, then save.".into()
        } else {
            format!(
                "Review the downloaded metadata. {}",
                result.notices.join(" ")
            )
        };
    }
}

fn labeled_field(editor: &Editor, i: usize, p: Palette, ready: bool) -> El {
    let (_, label) = FIELDS[i];
    let input = if i == 9 {
        multiline_field(
            &editor.fields[i],
            format!("field-{i}"),
            label,
            p,
            ready,
            move |s: &mut State| &mut s.editor.as_mut().unwrap().fields[i],
        )
    } else {
        text_field(
            &editor.fields[i],
            format!("field-{i}"),
            label,
            "",
            p,
            ready,
            move |s: &mut State| &mut s.editor.as_mut().unwrap().fields[i],
        )
    };
    col()
        .w_full()
        .min_w(0.)
        .gap(4.)
        .child(field_label(label, p))
        .child(input)
}

pub(crate) fn view(s: &State, editor: &Editor, p: Palette) -> El {
    let ready = !s.busy;
    let mut fields = card(p)
        .grow(1.)
        .min_w(0.)
        .padding(20.)
        .gap(12.)
        .child(section("Bibliographic details", p))
        .child(labeled_field(editor, 0, p, ready))
        .child(labeled_field(editor, 1, p, ready))
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 2, p, ready).grow(3.))
                .child(labeled_field(editor, 3, p, ready).w(130.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 5, p, ready).grow(2.))
                .child(labeled_field(editor, 10, p, ready).w(160.))
                .child(labeled_field(editor, 7, p, ready).w(180.)),
        )
        .child(
            row()
                .w_full()
                .gap(12.)
                .child(labeled_field(editor, 4, p, ready).grow(3.))
                .child(labeled_field(editor, 8, p, ready).w(130.)),
        )
        .child(labeled_field(editor, 6, p, ready))
        .child(subtle_divider(p))
        .child(labeled_field(editor, 9, p, ready));

    if !editor.custom.is_empty() {
        fields = fields.child(divider(p)).child(section("Custom columns", p));
        for (i, (key, name, _, draft)) in editor.custom.iter().enumerate() {
            let input = text_field(
                draft,
                format!("custom-{key}"),
                name.clone(),
                "",
                p,
                ready,
                move |s: &mut State| &mut s.editor.as_mut().unwrap().custom[i].3,
            );
            fields = fields.child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(field_label(name, p))
                    .child(input),
            );
        }
    }

    let mut art = card(p)
        .w(340.)
        .padding(18.)
        .gap(12.)
        .child(section("Cover art", p));
    if let Some(img) = &editor.preview {
        art = art.child(
            col()
                .w_full()
                .py(14.)
                .radius(12.)
                .fill(p.surface_container_high)
                .border(1., p.outline_variant)
                .center()
                .child(
                    col()
                        .w(128.)
                        .h(192.)
                        .radius(6.)
                        .shadow(2., 10., p.shadow)
                        .child(
                            el().w(128.)
                                .h(192.)
                                .radius(6.)
                                .pixels_fit(img.pixels(), rune::SurfaceFit::Fit),
                        ),
                ),
        );
    } else {
        art = art.child(
            col()
                .w_full()
                .h(140.)
                .radius(12.)
                .fill(p.surface_container_high)
                .border(1., p.outline_variant)
                .center()
                .child(muted("No cover image", p)),
        );
    }
    art = art.child(
        row()
            .w_full()
            .gap(6.)
            .child(
                tonal_button("replace-cover", "Choose image…", p, ready, |_, tx| {
                    tx.open_file(
                        dialog("Choose a book cover")
                            .filter("Cover images", &["jpg", "jpeg", "png", "webp"]),
                        |s: &mut State, answer, _| {
                            if let Some(path) = s.picked(answer) {
                                s.set_cover_draft(Some(path))
                            }
                        },
                    )
                })
                .grow(1.),
            )
            .child(
                button("generate-cover", "Generate", p, ready, |s, _| {
                    s.change_cover("generate")
                })
                .grow(1.),
            ),
    );
    if let Some((_, editions)) = &editor.editions {
        let mut list = col()
            .key("metadata-editions")
            .w_full()
            .gap(8.)
            .child(subtle_divider(p))
            .child(section("Matching editions", p));
        for (index, edition) in editions.iter().enumerate() {
            let description = ["title", "authors", "publisher", "pubdate"]
                .into_iter()
                .filter_map(|k| edition.values.get(k))
                .chain(edition.identifiers.get("isbn"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
            list = list.child(button(
                &format!("metadata-edition-{index}"),
                &description,
                p,
                ready,
                move |s, _| s.select_edition(index),
            ));
        }
        art = art.child(list);
    }
    if editor.kindle_editions.len() > 1 {
        let mut list = col()
            .key("metadata-kindle-editions")
            .w_full()
            .gap(8.)
            .child(subtle_divider(p))
            .child(section("Kindle editions", p));
        for (i, (label, path)) in editor.kindle_editions.iter().enumerate() {
            let selected = path.clone();
            list = list.child(button(
                &format!("kindle-edition-{i}"),
                label,
                p,
                ready,
                move |s, _| s.set_cover_draft(Some(selected.clone())),
            ));
        }
        art = art.child(list);
    }
    if editor.cover_path.is_some() {
        art = art.child(
            col()
                .key("metadata-cover-tools")
                .w_full()
                .gap(12.)
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .child(
                            button("rotate", "Rotate right", p, ready, |s, _| {
                                s.change_cover("rotate")
                            })
                            .grow(1.),
                        )
                        .child(
                            danger_button(
                                "remove-cover",
                                "Remove cover",
                                p,
                                ready,
                                false,
                                |s, _| s.set_cover_draft(None),
                            )
                            .grow(1.),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(4.)
                        .child(field_label("Crop (x, y, width, height in px)", p))
                        .child(
                            row()
                                .w_full()
                                .gap(6.)
                                .center_y()
                                .child(
                                    text_field(
                                        &editor.crop_box,
                                        "crop-box",
                                        "Crop rectangle",
                                        "0, 0, width, height",
                                        p,
                                        ready,
                                        |s: &mut State| &mut s.editor.as_mut().unwrap().crop_box,
                                    )
                                    .grow(1.)
                                    .min_w(0.),
                                )
                                .child(button("crop", "Crop", p, ready, |s, _| {
                                    s.change_cover("crop")
                                })),
                        ),
                ),
        );
    }
    art = art.child(
        col()
            .key("metadata-download-section")
            .w_full()
            .gap(12.)
            .child(subtle_divider(p))
            .child(heading("Download metadata", 15., p))
            .child(muted(
                "Look up bibliographic fields and covers from configured sources before saving.",
                p,
            ))
            .child(
                row().w_full().child(
                    tonal_button("lookup-all", "Configured sources", p, ready, |s, _| {
                        s.download_metadata(None)
                    })
                    .grow(1.),
                ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.)
                    .child(
                        button("lookup-amazon", "Amazon", p, ready, |s, _| {
                            s.download_metadata(Some("Amazon.com"))
                        })
                        .grow(1.),
                    )
                    .child(
                        button("lookup-google", "Google Books", p, ready, |s, _| {
                            s.download_metadata(Some("Google"))
                        })
                        .grow(1.),
                    ),
            )
            .child(
                row().w_full().child(
                    button(
                        "lookup-kindle-hires",
                        "Download Kindle covers",
                        p,
                        ready,
                        |s, _| s.download_metadata(Some(calibre_providers::KINDLE_COVERS)),
                    )
                    .grow(1.),
                ),
            ),
    );

    let title_preview = editor.fields[0].text.trim();
    let mut bar = row()
        .w_full()
        .center_y()
        .gap(10.)
        .child(headline("Edit metadata & cover", p));
    if !title_preview.is_empty() {
        bar = bar.child(badge(
            title_preview,
            p.secondary_container,
            p.on_secondary_container,
        ));
    }
    bar = bar
        .child(el().grow(1.))
        .child(button("cancel", "Cancel", p, ready, |s, _| {
            s.editor = None;
            s.message.clear();
        }))
        .child(filled_button("save", "Save changes", p, ready, |s, _| {
            s.save_metadata()
        }));

    let mut root = col()
        .key("screen-metadata")
        .w_full()
        .h_full()
        .fill(p.surface)
        .child(top_bar(bar, p))
        .child(
            row()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .padding(16.)
                .gap(16.)
                .child(fields.scroll(ScrollSpec {
                    stick_bottom: false,
                }))
                .child(art.scroll(ScrollSpec {
                    stick_bottom: false,
                })),
        );
    if !s.message.is_empty() {
        root = root.child(
            row()
                .w_full()
                .px(16.)
                .pb(12.)
                .child(status_banner(&s.message, s.busy, p)),
        );
    }
    root
}

#[cfg(test)]
#[path = "metadata_tests.rs"]
mod metadata_tests;
