//! Drive the Rune editor against a temporary native catalogue, including a custom column.
use super::cover_art::CoverEdit;
use super::*;
use crate::{Library, ui};
use rune::{Env, Runtime};
use rusqlite::{Connection, OpenFlags};
use std::{
    fs,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn seed_library(work: &Path, library: &Path) {
    bindery_catalogue::create(library).unwrap();
    let source = work.join("fixture.txt");
    fs::write(&source, b"unchanged text").unwrap();
    let cover = work.join("original.jpg");
    image::RgbImage::from_pixel(30, 42, image::Rgb([15, 102, 70]))
        .save(&cover)
        .unwrap();
    let mi = bindery_catalogue::Import {
        title: "An earlier title".into(),
        authors: vec!["Zeta, Ada".into(), "Alpha and Bob".into()],
        fields: [
            ("publisher", "First press"),
            ("series", "First series"),
            ("series_index", "2.5"),
            ("tags", "Rare, Collected"),
            ("languages", "fra, eng"),
            ("rating", "3.5"),
            ("comments", "<p>Earlier text</p>"),
            ("identifiers", "isbn:9780547928227, local:keeper"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect(),
        cover: Some(fs::read(cover).unwrap()),
    };
    assert_eq!(bindery_catalogue::add(library, &source, &mi).unwrap(), 1);
    let db = Connection::open(library.join("metadata.db")).unwrap();
    let (folder, stem): (String, String) = db
        .query_row(
            "SELECT path,name FROM books JOIN data ON data.book=books.id WHERE books.id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let html = b"<p>unchanged markup</p>";
    fs::write(library.join(folder).join(format!("{stem}.html")), html).unwrap();
    db.execute(
        "INSERT INTO data(book,format,name,uncompressed_size) VALUES (1,'HTML',?,?)",
        rusqlite::params![stem, html.len() as i64],
    )
    .unwrap();
    db.execute_batch("INSERT INTO custom_columns(id,label,name,datatype,normalized) VALUES(1,'shelf','Shelf code','text',1);
        CREATE TABLE custom_column_1(id INTEGER PRIMARY KEY,value TEXT);
        CREATE TABLE books_custom_column_1_link(id INTEGER PRIMARY KEY,book INTEGER,value INTEGER);
        INSERT INTO custom_column_1 VALUES(1,'H-301'); INSERT INTO books_custom_column_1_link VALUES(1,1,1);").unwrap();
}

fn edit_field(state: &mut State, key: &str, value: &str) {
    let index = FIELDS.iter().position(|(k, _)| *k == key).unwrap();
    state.editor.as_mut().unwrap().fields[index] = TextEdit::new(value);
}

fn check_preview(image: &rune::Image) {
    let until = Instant::now() + Duration::from_secs(10);
    while !image.is_ready() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(image.is_ready() && image.size().is_some() && !image.is_not_found());
}

#[test]
fn metadata_and_cover_survive_real_library_round_trip() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("Archive Library");
    seed_library(work.path(), &root);
    let mut state = State {
        images: Some(rune::ImageCache::new(Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&root).unwrap());
    crate::tests::wait_cover(&mut state);
    let seeded = state.book().unwrap();
    let files: BTreeMap<_, _> = seeded
        .formats
        .iter()
        .map(|fmt| {
            (
                fmt.name.clone(),
                fs::read(seeded.file(&root, fmt).unwrap()).unwrap(),
            )
        })
        .collect();
    state.edit();
    let original = state.editor.as_ref().unwrap();
    assert_eq!(original.value("authors"), "Zeta, Ada & Alpha and Bob");
    assert_eq!(original.value("series_index"), "2.5");
    assert_eq!(original.value("languages"), "fra, eng");
    assert_eq!(original.value("rating"), "3.5");
    assert_eq!(original.custom[0].draft.text, "H-301");
    assert!(original.changes().unwrap().is_empty());
    assert_eq!(original.crop_box.text, "0, 0, 30, 42");
    let original_cover = original.cover_path.clone().unwrap();
    let original_bytes = fs::read(&original_cover).unwrap();
    let previous_dir = original_cover.parent().unwrap().to_path_buf();
    check_preview(original.preview.as_ref().unwrap());

    // Cancel via the rendered control after rotating the original cover and editing a field.
    let previous = state.editor.as_ref().unwrap().cover_path.clone();
    state.editor.as_mut().unwrap().crop_box = TextEdit::new("10, 20, 30");
    state.change_cover(CoverEdit::Crop);
    assert!(!state.busy);
    assert!(state.message.contains("width"));
    assert_eq!(state.editor.as_ref().unwrap().cover_path, previous);
    state.change_cover(CoverEdit::RotateRight);
    crate::tests::drain_job(&mut state);
    edit_field(&mut state, "title", "Canceled title");
    let draft = state.editor.as_ref().unwrap().cover_path.clone().unwrap();
    assert_eq!(cover::dimensions(&draft).unwrap(), (42, 30));
    let mut rt = Runtime::new(
        state,
        ui::view,
        (1100., 780.),
        Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.frame(0.);
    let (x, y) = rt.find("cancel").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    // Dirty draft asks for discard confirmation before closing.
    assert!(rt.state.editor.is_some());
    let (dx, dy) = rt.find("metadata-discard-yes").unwrap();
    rt.pointer_down(dx, dy);
    rt.pointer_up(dx, dy);
    rt.frame(2. / 60.);
    assert!(rt.state.editor.is_none());
    let cleanup_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while draft.exists() && std::time::Instant::now() < cleanup_deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!draft.exists());
    assert_eq!(fs::read(&original_cover).unwrap(), original_bytes);
    assert_eq!(
        Library::open(&root).unwrap().books[0].title,
        "An earlier title"
    );

    let state = &mut rt.state;
    state.edit();
    // An unrelated edit must not split a pre-existing author's name at "and".
    actions::set_fields(
        &root,
        1,
        &actions::MetadataChanges {
            fields: BTreeMap::from([("publisher".into(), "New press".into())]),
            cover: None,
        },
    )
    .unwrap();
    state.set_library(Library::open(&root).unwrap());
    assert_eq!(
        state.book().unwrap().authors,
        ["Zeta, Ada", "Alpha and Bob"]
    );
    state.edit();
    let fields = [
        ("title", "L’Atlas de minuit"),
        ("authors", "Second, B. & First, A."),
        ("series", "Travel journals"),
        ("series_index", "4.5"),
        ("tags", "Atlas, Navigation"),
        ("publisher", "Éditions Nord"),
        (
            "identifiers",
            "doi:10.1000/example, isbn:9780547928227, local:keeper",
        ),
        ("languages", "deu, jpn"),
        ("rating", "4.5"),
        ("comments", "<p>A &amp; B — édition revue</p>"),
    ];
    for (key, val) in fields {
        edit_field(state, key, val);
    }
    // A fetched result is a preview in the draft. Preserve the user-defined identifier.
    let picked = work.path().join("downloaded.png");
    image::RgbImage::from_pixel(80, 110, image::Rgb([200, 35, 16]))
        .save(&picked)
        .unwrap();
    let e = state.editor.as_ref().unwrap();
    let query = LookupQuery {
        title: e.value("title").into(),
        authors: e.value("authors").into(),
        identifiers: e.value("identifiers").into(),
        source: Some("Google"),
    };
    let book_id = state.editor.as_ref().unwrap().book_id;
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            kindle_editions: Vec::new(),
            values: Values::from([("identifiers".into(), "google:book123".into())]),
            cover: Some(picked),
            notices: Vec::new(),
            ..Default::default()
        },
    );
    // A stale lookup result from another book must not overwrite the active editor.
    state.received_lookup(
        book_id + 999,
        query.clone(),
        Downloaded {
            values: Values::from([("title".into(), "Wrong Book".into())]),
            ..Default::default()
        },
    );
    assert_eq!(
        state.editor.as_ref().unwrap().value("title"),
        "L’Atlas de minuit"
    );
    // Repeating the same input and source restores the reviewed result without a network job.
    edit_field(state, "identifiers", &query.identifiers);
    state.download_metadata(query.source);
    assert!(!state.busy);
    assert!(
        state
            .editor
            .as_ref()
            .unwrap()
            .value("identifiers")
            .contains("google:book123")
    );
    let e = state.editor.as_mut().unwrap();
    check_preview(e.preview.as_ref().unwrap());
    assert_eq!(e.crop_box.text, "0, 0, 80, 110");
    e.crop_box = TextEdit::new("10, 20, 35, 50");
    state.change_cover(CoverEdit::Crop);
    crate::tests::drain_job(state);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert!(!changes.fields.is_empty());
    assert!(changes.cover.as_ref().is_some_and(Option::is_some));
    assert_eq!(fs::read(&original_cover).unwrap(), original_bytes);
    actions::set_fields(&root, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    crate::tests::wait_cover(state);
    let updated = state.book().unwrap();
    assert_eq!(updated.authors, ["Second, B.", "First, A."]);
    assert_eq!(updated.formats.len(), 2);
    for fmt in &updated.formats {
        let bytes = fs::read(updated.file(&root, fmt).unwrap()).unwrap();
        assert_eq!(bytes, files[&fmt.name]);
    }
    let new_cover = updated.cover(&root).unwrap();
    assert_ne!(new_cover.parent().unwrap(), previous_dir);
    assert_eq!(cover::dimensions(&new_cover).unwrap(), (35, 50));
    state.edit();
    let e = state.editor.as_ref().unwrap();
    for (key, val) in fields {
        if key == "identifiers" {
            assert_eq!(
                e.value(key),
                "doi:10.1000/example, google:book123, isbn:9780547928227, local:keeper"
            );
        } else {
            assert_eq!(e.value(key), val, "{key}");
        }
    }
    let conn =
        Connection::open_with_flags(root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let shelf:String=conn.query_row("SELECT c.value FROM custom_column_1 c JOIN books_custom_column_1_link l ON l.value=c.id WHERE l.book=1",[],|r|r.get(0)).unwrap();
    assert_eq!(shelf, "H-301");

    // Cover-only replacement retains the same on-disk path. The next preview must
    // update even while a previous frame keeps a handle to the old texture alive.
    let old_preview = state.cover.clone().unwrap();
    check_preview(&old_preview);
    state.change_cover(CoverEdit::RotateRight);
    crate::tests::drain_job(state);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    actions::set_fields(&root, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    crate::tests::wait_cover(state);
    let refreshed = state.cover.as_ref().unwrap();
    check_preview(refreshed);
    assert_eq!(refreshed.intrinsic_size(), Some([50.0, 35.0]));
    assert_ne!(refreshed.id(), old_preview.id());
    state.edit();
    state.set_cover_draft(None);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert_eq!(
        changes,
        actions::MetadataChanges {
            fields: BTreeMap::new(),
            cover: Some(None),
        }
    );
    assert!(new_cover.exists());
    actions::set_fields(&root, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    crate::tests::wait_cover(state);
    assert!(state.book().unwrap().cover(&root).is_none());
    assert!(!new_cover.exists());
    assert_eq!(state.book().unwrap().authors, ["Second, B.", "First, A."]);
    state.edit();
    assert!(state.editor.as_ref().unwrap().preview.is_none());
}

#[test]
fn kindle_edition_covers_are_individually_selectable_drafts() {
    let dir = tempfile::tempdir().unwrap();
    let a = include_bytes!("../../providers/tests/kindle/cover-1.png");
    let b = include_bytes!("../../providers/tests/kindle/cover-2.png");
    let mut metadata = bindery_providers::BookMetadata {
        cover: Some(b.to_vec()),
        ..Default::default()
    };
    for (asin, bytes, size) in [
        ("B000000002", b.as_slice(), (48, 64)),
        ("B000000001", a.as_slice(), (24, 32)),
    ] {
        metadata
            .kindle_editions
            .push(bindery_providers::KindleCover {
                asin: asin.into(),
                image: bytes.into(),
                dimensions: size,
            });
    }
    let staged = super::stage_download(metadata, dir.path()).unwrap();
    assert_eq!(
        image::image_dimensions(staged.cover.unwrap()).unwrap(),
        (48, 64)
    );
    assert_eq!(staged.kindle_editions.len(), 2);
    let edition = &staged.kindle_editions[1];
    assert_eq!(edition.asin, "B000000001");
    assert_eq!(edition.dimensions, (24, 32));
    assert_eq!(image::image_dimensions(&edition.path).unwrap(), (24, 32));
}

#[test]
fn selecting_a_ranked_edition_and_applying_saved_preferences() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("Editions");
    seed_library(work.path(), &root);
    let mut state = State {
        images: Some(rune::ImageCache::new(Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let query = LookupQuery {
        title: "Atlas".into(),
        authors: "Ada".into(),
        identifiers: String::new(),
        source: Some("Google"),
    };
    let edition = |title: &str, isbn: &str| bindery_providers::BookMetadata {
        values: Values::from([
            ("title".into(), title.into()),
            ("authors".into(), "Ada Reader".into()),
        ]),
        identifiers: BTreeMap::from([("isbn".into(), isbn.into())]),
        ..Default::default()
    };
    let book_id = state.editor.as_ref().unwrap().book_id;
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            choices: vec![
                edition("Atlas: Compact", "9780743273565"),
                edition("Atlas: Illustrated", "9780062315007"),
            ],
            ..Default::default()
        },
    );
    assert_eq!(
        state.editor.as_ref().unwrap().value("title"),
        "An earlier title"
    );
    let mut rt = Runtime::new(
        state,
        ui::view,
        (1450., 1700.),
        Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.frame(0.);
    let (x, y) = rt.find("metadata-edition-1").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    let start = Instant::now();
    while rt.state.busy && start.elapsed() < Duration::from_secs(8) {
        thread::sleep(Duration::from_millis(10));
        if let Some(result) = rt.state.job.take() {
            rt.state.busy = false;
            match result.unwrap() {
                Update::Lookup(id, query, result) => rt.state.received_lookup(id, query, result),
                _ => panic!("expected an edition lookup"),
            }
        }
        rt.frame(1. / 60.);
    }
    assert!(!rt.state.busy, "edition lookup timed out");
    let state = &mut rt.state;
    assert_eq!(
        state.editor.as_ref().unwrap().value("title"),
        "Atlas: Illustrated",
        "{}",
        state.message
    );
    assert!(
        state
            .editor
            .as_ref()
            .unwrap()
            .value("identifiers")
            .contains("isbn:9780062315007")
    );
    let result = Downloaded {
        values: Values::from([
            ("title".into(), "Ignored".into()),
            ("tags".into(), "Collected, Sea".into()),
            ("comments".into(), "New line".into()),
        ]),
        preferences: bindery_providers::ApplyPreferences {
            ignored: ["title".into()].into_iter().collect(),
            append_comments: true,
        },
        ..Default::default()
    };
    let book_id = state.editor.as_ref().unwrap().book_id;
    state.received_lookup(book_id, query, result);
    let e = state.editor.as_ref().unwrap();
    assert_eq!(e.value("title"), "Atlas: Illustrated");
    assert_eq!(e.value("tags"), "Sea, Collected, Rare");
    assert_eq!(
        e.value("comments"),
        "<p>Earlier text</p>\n\n<p class=\"description\">New line</p>"
    );
    assert_eq!(
        Library::open(&root).unwrap().books[0].title,
        "An earlier title"
    );
}

#[test]
fn metadata_lookup_pubdate_cover_toggle_ignored_cover_revert_and_edition_cache() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("LookupFixes");
    actions::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, "story").unwrap();
    let cover_orig = dir.path().join("orig.png");
    image::RgbImage::from_pixel(12, 16, image::Rgb([10, 20, 30]))
        .save(&cover_orig)
        .unwrap();
    let cover_dl = dir.path().join("dl.png");
    image::RgbImage::from_pixel(24, 32, image::Rgb([200, 100, 50]))
        .save(&cover_dl)
        .unwrap();

    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "Original".into(),
            authors: vec!["Ada".into()],
            fields: [("pubdate".into(), "2020-05-10".into())]
                .into_iter()
                .collect(),
            cover: Some(fs::read(&cover_orig).unwrap()),
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let book_id = state.editor.as_ref().unwrap().book_id;
    let query = LookupQuery {
        title: "Original".into(),
        authors: "Ada".into(),
        identifiers: String::new(),
        source: None,
    };

    // 1. Partial pubdate ("2024-06") normalizes cleanly and syncs DateField; invalid pubdate does not poison it.
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            values: Values::from([("pubdate".into(), "2024-06".into())]),
            ..Default::default()
        },
    );
    let e = state.editor.as_ref().unwrap();
    assert_eq!(e.value("pubdate"), "2024-06-15");
    assert_eq!(
        e.pubdate_field.value(),
        rune_kit::DateValue::parse("2024-06-15")
    );

    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            values: Values::from([("pubdate".into(), "Spring 2024".into())]),
            ..Default::default()
        },
    );
    let e = state.editor.as_ref().unwrap();
    assert_eq!(
        e.value("pubdate"),
        "2024-06-15",
        "invalid pubdate must not poison draft"
    );

    // 2. Ignored "cover" preference prevents replacing cover draft.
    let orig_cover_path = e.cover_path.clone();
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            cover: Some(cover_dl.clone()),
            preferences: bindery_providers::ApplyPreferences {
                ignored: ["cover".into()].into_iter().collect(),
                append_comments: false,
            },
            ..Default::default()
        },
    );
    assert_eq!(state.editor.as_ref().unwrap().cover_path, orig_cover_path);

    // 3. Non-ignored cover sets lookup_downloaded_cover and can toggle OFF then back ON in UI.
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            cover: Some(cover_dl.clone()),
            ..Default::default()
        },
    );
    assert_eq!(
        state.editor.as_ref().unwrap().cover_path.as_ref(),
        Some(&cover_dl)
    );
    let mut rt = Runtime::new(
        state,
        ui::view,
        (1450., 1700.),
        Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.frame(0.5);
    let (x, y) = rt.find("lookup-diff-cover").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert_eq!(
        rt.state.editor.as_ref().unwrap().cover_path,
        orig_cover_path,
        "Toggling switch OFF must restore previous cover"
    );
    let (x, y) = rt.find("lookup-diff-cover").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert_eq!(
        rt.state.editor.as_ref().unwrap().cover_path.as_ref(),
        Some(&cover_dl),
        "Toggling switch back ON must restore downloaded cover"
    );

    // 4. revert_draft resets confirm_discard and restores crop_box dimensions.
    {
        let ed = rt.state.editor.as_mut().unwrap();
        ed.confirm_discard = true;
        ed.revert_draft(rt.state.images.as_ref());
        assert!(!ed.confirm_discard);
        assert_eq!(ed.crop_box.text, "0, 0, 12, 16");
    }

    // 5. Edition choice does not clobber cached edition choices in last_lookup.
    let edition = |title: &str| bindery_providers::BookMetadata {
        values: Values::from([("title".into(), title.into())]),
        ..Default::default()
    };
    rt.state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            choices: vec![edition("Edition A"), edition("Edition B")],
            ..Default::default()
        },
    );
    assert!(rt.state.editor.as_ref().unwrap().editions.is_some());
    rt.state.received_lookup(
        book_id,
        query,
        Downloaded {
            values: Values::from([("title".into(), "Edition A".into())]),
            from_edition_choice: true,
            ..Default::default()
        },
    );
    assert!(rt.state.editor.as_ref().unwrap().editions.is_none());
    // Re-running download_metadata with the same query within 120s re-opens the cached edition chooser.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Original".into());
    rt.state.download_metadata(None);
    assert_eq!(
        rt.state
            .editor
            .as_ref()
            .unwrap()
            .editions
            .as_ref()
            .map(|(_, list)| list.len()),
        Some(2),
        "Cached edition chooser must still be preserved after picking an edition"
    );
}

#[test]
fn custom_float_column_ending_in_index_is_not_treated_as_series_index() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("library");
    bindery_catalogue::create(&root).unwrap();
    let src = work.path().join("book.txt");
    fs::write(&src, b"body").unwrap();
    let (book_id, _) = bindery_catalogue::import_file(&root, &src).unwrap();
    bindery_catalogue::custom::create(
        &root,
        "price_index",
        "Price Index",
        "float",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&root, "arc", "Arc", "series", false, serde_json::json!({}))
        .unwrap();
    bindery_catalogue::edit(
        &root,
        book_id,
        &BTreeMap::from([
            ("#price_index".into(), "12.5".into()),
            ("#arc".into(), "Saga".into()),
            ("#arc_index".into(), "2.0".into()),
        ]),
        None,
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    {
        let ed = state.editor.as_ref().unwrap();
        let price = ed.custom.iter().find(|c| c.key == "#price_index").unwrap();
        assert!(
            !price.is_series_index,
            "user-defined float column ending in _index must not be flagged as series index"
        );
        let arc_idx = ed.custom.iter().find(|c| c.key == "#arc_index").unwrap();
        assert!(
            arc_idx.is_series_index,
            "synthetic series-index row must be flagged as series index"
        );
    }

    // Render editor with negative value on #price_index; it must not clamp to 0.0.
    {
        let ed = state.editor.as_mut().unwrap();
        let price = ed
            .custom
            .iter_mut()
            .find(|c| c.key == "#price_index")
            .unwrap();
        price.draft = TextEdit::new("-2.5");
        price.sync_typed_state();
    }
    let mut rt = Runtime::new(
        state,
        ui::view,
        (1100., 780.),
        Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.frame(0.5);
    let changes = rt.state.editor.as_ref().unwrap().changes().unwrap();
    assert_eq!(
        changes.fields.get("#price_index").map(String::as_str),
        Some("-2.5")
    );
    actions::set_fields(&root, book_id, &changes).unwrap();
    rt.state.set_library(Library::open(&root).unwrap());
    rt.state.edit();
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("#price_index"),
        "-2.5"
    );

    // Clearing #price_index to empty must succeed (unlike synthetic series-index rows).
    {
        let ed = rt.state.editor.as_mut().unwrap();
        let price = ed
            .custom
            .iter_mut()
            .find(|c| c.key == "#price_index")
            .unwrap();
        price.draft = TextEdit::new("");
        price.sync_typed_state();
    }
    let clear_changes = rt.state.editor.as_ref().unwrap().changes().unwrap();
    assert_eq!(
        clear_changes.fields.get("#price_index").map(String::as_str),
        Some("")
    );
    actions::set_fields(&root, book_id, &clear_changes).unwrap();
    rt.state.set_library(Library::open(&root).unwrap());
    assert!(
        rt.state
            .book()
            .unwrap()
            .extra
            .get("#price_index")
            .is_none_or(|v| v.is_empty() || v[0].is_empty()),
        "cleared #price_index should be empty in library"
    );

    // Clearing synthetic #arc_index must still be rejected as non-numeric.
    rt.state.edit();
    {
        let ed = rt.state.editor.as_mut().unwrap();
        let arc_idx = ed
            .custom
            .iter_mut()
            .find(|c| c.key == "#arc_index")
            .unwrap();
        arc_idx.draft = TextEdit::new("");
        arc_idx.sync_typed_state();
    }
    let err = rt.state.editor.as_ref().unwrap().changes().unwrap_err();
    assert_eq!(err, "Arc number must be a number.");
}

#[cfg(unix)]
#[test]
fn non_utf8_cover_path_saves_via_typed_metadata_changes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("library");
    bindery_catalogue::create(&root).unwrap();
    let src = work.path().join("book.txt");
    fs::write(&src, b"body").unwrap();
    let (book_id, _) = bindery_catalogue::import_file(&root, &src).unwrap();

    let non_utf8_name = OsStr::from_bytes(b"cover-\xff-nonutf8.jpg");
    let cover_path = work.path().join(non_utf8_name);
    assert!(
        cover_path.to_str().is_none(),
        "test fixture path must be non-UTF-8"
    );

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();

    // Some filesystems (e.g. macOS APFS) reject creating non-UTF-8 filenames with EILSEQ.
    // When creation succeeds (e.g. Linux), stage via set_cover_draft and verify full save;
    // otherwise stage cover_path directly and verify Editor::changes() + actions::set_fields()
    // preserve the PathBuf to fs::read instead of failing UTF-8 encoding.
    let img = image::RgbImage::from_pixel(24, 36, image::Rgb([30, 90, 150]));
    let created_on_disk = img.save(&cover_path).is_ok();
    if created_on_disk {
        state.set_cover_draft(Some(cover_path.clone()));
    } else {
        state.editor.as_mut().unwrap().cover_path = Some(cover_path.clone());
    }

    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert!(!changes.is_empty());
    assert!(changes.fields.is_empty());
    assert_eq!(changes.cover, Some(Some(cover_path)));

    if created_on_disk {
        actions::set_fields(&root, book_id, &changes).unwrap();
        let reloaded = Library::open(&root).unwrap();
        assert!(
            reloaded.books[0].cover(&root).is_some(),
            "non-UTF-8 cover path must save into library without UTF-8 encoding failure"
        );
    } else {
        let err = actions::set_fields(&root, book_id, &changes).unwrap_err();
        assert!(
            !err.contains("Invalid field encoding"),
            "set_fields must not reject non-UTF-8 cover paths before fs::read: {err}"
        );
    }
}

#[test]
fn fractional_rating_input_stays_mounted_during_backspace_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("Half Star.txt");
    fs::write(&src, b"body").unwrap();
    let (book_id, _) = bindery_catalogue::import_file(&root, &src).unwrap();
    bindery_catalogue::edit(
        &root,
        book_id,
        &std::collections::BTreeMap::from([("rating".into(), "2.5".into())]),
        None,
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        crate::ui::view,
        (1100., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&root).unwrap());
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("field-8").is_some(),
        "initial 2.5 shows raw rating input"
    );

    // Simulate backspacing "2.5" -> "2." -> "" while editing into another fractional value.
    for intermediate in ["2.", "2", ""] {
        rt.state
            .editor
            .as_mut()
            .unwrap()
            .set_field_text("rating", intermediate.to_owned());
        rt.invalidate();
        rt.frame(0.5);
        assert!(
            rt.find("field-8").is_some(),
            "field-8 must stay mounted for intermediate text {intermediate:?}"
        );
    }
}

#[test]
fn lookup_diff_uses_live_series_index_dedups_tags_and_trims_rating() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"body").unwrap();
    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "Original".into(),
            authors: vec!["Ada".into()],
            fields: [
                ("series".into(), "Saga".into()),
                ("series_index".into(), "1".into()),
                ("tags".into(), "Existing".into()),
                ("rating".into(), "3.5".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let book_id = state.editor.as_ref().unwrap().book_id;
    let query = LookupQuery {
        title: "Original".into(),
        authors: "Ada".into(),
        identifiers: String::new(),
        source: None,
    };

    // Uncommitted NumberField edit ("4") must be captured as `before` in lookup_diff.
    state
        .editor
        .as_mut()
        .unwrap()
        .series_index_field
        .set_value(Some(4.0));
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            values: BTreeMap::from([
                ("series_index".into(), "2".into()),
                ("tags".into(), "Sci-Fi, , sci-fi, Existing, ".into()),
            ]),
            ..Downloaded::default()
        },
    );
    let editor = state.editor.as_ref().unwrap();
    let series_diff = editor
        .lookup_diff
        .iter()
        .find(|(k, _, _, _)| k == "series_index")
        .expect("series_index diff row");
    assert_eq!(series_diff.2, "4");
    assert_eq!(series_diff.3, "2");
    assert_eq!(editor.value("tags"), "Sci-Fi, Existing");

    // Empty initial tags also filter empty tokens and dedup case-insensitively.
    state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("tags", String::new());
    state.received_lookup(
        book_id,
        query,
        Downloaded {
            values: BTreeMap::from([("tags".into(), " , Alpha, alpha, Beta , ".into())]),
            ..Downloaded::default()
        },
    );
    assert_eq!(state.editor.as_ref().unwrap().value("tags"), "Alpha, Beta");

    // Whitespace-padded rating validates and trims cleanly.
    edit_field(&mut state, "rating", " 4.5 ");
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert_eq!(
        changes.fields.get("rating").map(String::as_str),
        Some("4.5")
    );

    // Default cover save filename matches the active draft's image extension.
    assert_eq!(
        cover_art::default_cover_save_name(Some(Path::new("/tmp/draft.png"))),
        "cover.png"
    );
    assert_eq!(
        cover_art::default_cover_save_name(Some(Path::new("/tmp/art.WEBP"))),
        "cover.webp"
    );
    assert_eq!(cover_art::default_cover_save_name(None), "cover.jpg");
    assert_eq!(
        cover_art::default_cover_save_name(Some(Path::new("/tmp/noext"))),
        "cover.jpg"
    );
}
