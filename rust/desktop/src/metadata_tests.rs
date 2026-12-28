//! Drive the Rune editor against a temporary native catalogue, including a custom column.
use super::cover_art::CoverEdit;
use super::*;
use crate::Library;
use crate::tests::{click, drain_job, test_runtime, test_runtime_with, wait_cover};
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
    wait_cover(&mut state);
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

    // Neither a full-image crop nor a trim without borders should create a JPEG draft.
    for edit in [CoverEdit::Trim, CoverEdit::Crop] {
        state.change_cover(edit);
        if state.busy {
            drain_job(&mut state);
        }
        let editor = state.editor.as_ref().unwrap();
        assert_eq!(editor.cover_path.as_ref(), Some(&original_cover));
        assert!(editor.changes().unwrap().is_empty());
    }

    // Cancel via the rendered control after rotating the original cover and editing a field.
    let previous = state.editor.as_ref().unwrap().cover_path.clone();
    state.editor.as_mut().unwrap().crop_box = TextEdit::new("10, 20, 30");
    state.change_cover(CoverEdit::Crop);
    assert!(!state.busy);
    assert!(state.message.contains("width"));
    assert_eq!(state.editor.as_ref().unwrap().cover_path, previous);
    state.change_cover(CoverEdit::RotateRight);
    drain_job(&mut state);
    edit_field(&mut state, "title", "Canceled title");
    let draft = state.editor.as_ref().unwrap().cover_path.clone().unwrap();
    assert_eq!(cover::dimensions(&draft).unwrap(), (42, 30));
    let mut rt = test_runtime_with(state, (1100., 780.));
    click(&mut rt, "cancel");
    // Dirty draft asks for discard confirmation before closing.
    assert!(rt.state.editor.is_some());
    click(&mut rt, "metadata-discard-yes");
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
    drain_job(state);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert!(!changes.fields.is_empty());
    assert!(changes.cover.as_ref().is_some_and(Option::is_some));
    assert_eq!(fs::read(&original_cover).unwrap(), original_bytes);
    actions::set_fields(&root, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    wait_cover(state);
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
    drain_job(state);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    actions::set_fields(&root, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    wait_cover(state);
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
    wait_cover(state);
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
    let mut rt = test_runtime_with(state, (1450., 1700.));
    click(&mut rt, "metadata-edition-1");
    drain_job(&mut rt.state);
    rt.frame(1. / 60.);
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
    let mut rt = test_runtime_with(state, (1450., 1700.));
    click(&mut rt, "lookup-diff-cover");
    assert_eq!(
        rt.state.editor.as_ref().unwrap().cover_path,
        orig_cover_path,
        "Toggling switch OFF must restore previous cover"
    );
    click(&mut rt, "lookup-diff-cover");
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
    // Calibre 9.21 (#28): creating new custom columns ending in `_index` is rejected,
    // while pre-existing legacy libraries may still contain one.
    assert!(
        bindery_catalogue::custom::create(
            &root,
            "price_index",
            "Price Index",
            "float",
            false,
            serde_json::json!({}),
        )
        .is_err(),
        "creating a new custom column ending with _index must be rejected"
    );
    bindery_catalogue::custom::create(
        &root,
        "price_idx",
        "Price Index",
        "float",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(root.join("metadata.db")).unwrap();
        db.execute(
            "UPDATE custom_columns SET label = 'price_index' WHERE label = 'price_idx'",
            [],
        )
        .unwrap();
    }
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
    let mut rt = test_runtime_with(state, (1100., 780.));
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

    let mut rt = test_runtime((1100., 800.));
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

#[test]
fn ignore_fields_skips_cover_kindle_editions_and_specific_or_wildcard_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, "content").unwrap();
    let orig_cover = dir.path().join("orig.jpg");
    let dl_cover = dir.path().join("downloaded.jpg");
    image::RgbImage::from_pixel(20, 30, image::Rgb([10, 40, 80]))
        .save(&orig_cover)
        .unwrap();
    image::RgbImage::from_pixel(24, 36, image::Rgb([90, 20, 20]))
        .save(&dl_cover)
        .unwrap();
    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "Harbor".into(),
            authors: vec!["Ada".into()],
            fields: BTreeMap::from([("identifiers".into(), "isbn:1111111111".into())]),
            cover: Some(fs::read(&orig_cover).unwrap()),
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let book_id = state.editor.as_ref().unwrap().book_id;
    let initial_cover = state.editor.as_ref().unwrap().cover_path.clone();
    let query = LookupQuery {
        title: "Harbor".into(),
        authors: "Ada".into(),
        identifiers: "isbn:1111111111".into(),
        source: None,
    };

    // 1. Ignoring "cover" + "identifier:isbn" keeps existing cover, clears kindle_editions,
    //    preserves existing isbn, and merges non-ignored google identifier.
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            preferences: bindery_providers::ApplyPreferences {
                ignored: ["Cover".into(), "Identifier:ISBN".into()]
                    .into_iter()
                    .collect(),
                append_comments: false,
            },
            values: BTreeMap::from([(
                "identifiers".into(),
                "isbn:9999999999, google:vol42".into(),
            )]),
            cover: Some(dl_cover.clone()),
            kindle_editions: vec![KindleEditionCover {
                asin: "B000000001".into(),
                dimensions: (24, 36),
                path: dl_cover,
            }],
            ..Downloaded::default()
        },
    );
    let ed = state.editor.as_ref().unwrap();
    assert_eq!(ed.cover_path, initial_cover);
    assert!(ed.kindle_editions.is_empty());
    assert_eq!(ed.value("identifiers"), "google:vol42, isbn:1111111111");

    // 2. Ignoring "identifier:*" skips all downloaded identifiers without emitting a diff.
    state.received_lookup(
        book_id,
        query.clone(),
        Downloaded {
            preferences: bindery_providers::ApplyPreferences {
                ignored: ["identifier:*".into()].into_iter().collect(),
                append_comments: false,
            },
            values: BTreeMap::from([(
                "identifiers".into(),
                "amazon:B012345678, doi:10.1000/182".into(),
            )]),
            ..Downloaded::default()
        },
    );
    let ed = state.editor.as_ref().unwrap();
    assert_eq!(ed.value("identifiers"), "google:vol42, isbn:1111111111");
    assert!(ed.lookup_diff.is_empty());

    // 3. Ignoring "identifiers" skips all downloaded identifiers as well.
    state.received_lookup(
        book_id,
        query,
        Downloaded {
            preferences: bindery_providers::ApplyPreferences {
                ignored: ["identifiers".into()].into_iter().collect(),
                append_comments: false,
            },
            values: BTreeMap::from([("identifiers".into(), "oclc:7777".into())]),
            ..Downloaded::default()
        },
    );
    assert_eq!(
        state.editor.as_ref().unwrap().value("identifiers"),
        "google:vol42, isbn:1111111111"
    );
}

fn minimal_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let nbytes = name.as_bytes();
        let nlen = nbytes.len() as u16;
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nbytes);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nbytes);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn transparent_rgba_covers_composite_white_on_download_and_extract() {
    let dir = tempfile::tempdir().unwrap();
    let rgba = image::RgbaImage::from_fn(24, 32, |x, _| {
        if x < 12 {
            image::Rgba([0, 0, 0, 0])
        } else {
            image::Rgba([30, 90, 180, 255])
        }
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png_bytes = png.into_inner();

    // 1. stage_download (retailer + Kindle edition cover) composites alpha over white.
    let meta = bindery_providers::BookMetadata {
        cover: Some(png_bytes.clone()),
        kindle_editions: vec![bindery_providers::KindleCover {
            asin: "B00ALPHA01".into(),
            image: png_bytes.clone(),
            dimensions: (24, 32),
        }],
        ..Default::default()
    };
    let staged = super::stage_download(meta, dir.path()).unwrap();
    for path in [
        staged.cover.as_ref().unwrap(),
        &staged.kindle_editions[0].path,
    ] {
        let rgb = cover::load(path).unwrap().to_rgb8();
        let px = rgb.get_pixel(2, 16).0;
        assert!(
            px[0] > 240 && px[1] > 240 && px[2] > 240,
            "staged retailer cover transparent area must be white, got {px:?}"
        );
    }

    // 2. extract_from_format (CBZ with RGBA PNG cover) composites alpha over white.
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let cbz = dir.path().join("AlphaComic.cbz");
    fs::write(&cbz, minimal_stored_zip(&[("001.png", &png_bytes)])).unwrap();
    bindery_catalogue::import_file(&root, &cbz).unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    state.extract_from_format(true);
    drain_job(&mut state);
    let extracted = state
        .editor
        .as_ref()
        .unwrap()
        .cover_path
        .as_ref()
        .expect("extracted cover path");
    let rgb = cover::load(extracted).unwrap().to_rgb8();
    let px = rgb.get_pixel(2, 16).0;
    assert!(
        px[0] > 240 && px[1] > 240 && px[2] > 240,
        "extracted ebook cover transparent area must be white, got {px:?}"
    );
}

#[test]
fn tiff_cover_draft_and_revert_produce_ready_preview() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("TiffCoverLib");
    seed_library(work.path(), &root);

    let tiff_path = work.path().join("draft.tiff");
    image::RgbImage::from_pixel(40, 60, image::Rgb([180, 60, 40]))
        .save_with_format(&tiff_path, image::ImageFormat::Tiff)
        .unwrap();

    let mut state = State {
        images: Some(rune::ImageCache::new(Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&root).unwrap());
    wait_cover(&mut state);
    state.edit();

    assert!(state.set_cover_draft(Some(tiff_path.clone())));
    let editor = state.editor.as_ref().unwrap();
    assert_eq!(editor.cover_path.as_deref(), Some(tiff_path.as_path()));
    assert_eq!(editor.cover_dims, Some((40, 60)));
    check_preview(
        editor
            .preview
            .as_ref()
            .expect("TIFF draft must produce a decoded preview"),
    );

    // Reverting draft restores the original cover preview as well.
    let images = state.images.as_ref();
    let editor = state.editor.as_mut().unwrap();
    editor.revert_draft(images);
    check_preview(
        editor
            .preview
            .as_ref()
            .expect("reverted draft must produce a decoded preview"),
    );
}

#[test]
fn cover_art_picker_and_drop_target_accept_tif_extension() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("TifCoverLib");
    seed_library(work.path(), &root);

    let tif_path = work.path().join("draft.tif");
    image::RgbImage::from_pixel(32, 48, image::Rgb([40, 120, 200]))
        .save_with_format(&tif_path, image::ImageFormat::Tiff)
        .unwrap();

    let mut state = State {
        images: Some(rune::ImageCache::new(Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&root).unwrap());
    wait_cover(&mut state);
    state.edit();
    let mut rt = crate::tests::test_runtime_with(state, (1280., 960.));
    rt.frame(0.5);

    // 1. Cover picker dialog filter includes both "tif" and "tiff".
    let (x, y) = rt
        .find("replace-cover")
        .expect("replace-cover button must be rendered");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    let (_, opts) = rt
        .file_dialog()
        .expect("replace-cover must open file picker dialog");
    let exts: Vec<&str> = opts
        .filters
        .iter()
        .flat_map(|(_, exts)| exts.iter().map(String::as_str))
        .collect();
    assert!(exts.contains(&"tif"), "filter missing tif: {exts:?}");
    assert!(exts.contains(&"tiff"), "filter missing tiff: {exts:?}");
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.5);

    // 2. Dropping a .tif image onto cover-drop-target sets the cover draft.
    let drop_pos = rt
        .find("cover-drop-target")
        .expect("cover-drop-target must be rendered");
    rt.drop_files(vec![tif_path.clone()], Some(drop_pos));
    rt.frame(0.5);
    let editor = rt.state.editor.as_ref().unwrap();
    assert_eq!(editor.cover_path.as_deref(), Some(tif_path.as_path()));
    assert_eq!(editor.cover_dims, Some((32, 48)));
    check_preview(
        editor
            .preview
            .as_ref()
            .expect("dropped .tif draft must produce a decoded preview"),
    );
}

#[test]
fn parse_valid_identifier_pairs_preserves_commas_in_values_and_roundtrips_lookup() {
    let pairs = parse_valid_identifier_pairs("url:https://example.com/book,1, isbn:9780143127741");
    assert_eq!(
        pairs,
        vec![
            ("url".to_owned(), "https://example.com/book,1".to_owned()),
            ("isbn".to_owned(), "9780143127741".to_owned()),
        ]
    );
    assert_eq!(
        parse_valid_identifier_pairs("garbage, url:https://example.com/book,1"),
        vec![("url".to_owned(), "https://example.com/book,1".to_owned())]
    );
    assert!(parse_valid_identifier_pairs("not-an-id, still-bad").is_empty());

    let query = LookupQuery {
        title: "Book".into(),
        authors: "Author".into(),
        identifiers: "url:https://example.com/book,1".into(),
        source: None,
    };
    let lookup_req = provider_query(&query);
    assert_eq!(
        lookup_req.identifiers.get("url").map(String::as_str),
        Some("https://example.com/book,1")
    );

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, "content").unwrap();
    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "Book".into(),
            authors: vec!["Author".into()],
            fields: BTreeMap::from([(
                "identifiers".into(),
                "url:https://example.com/book,1".into(),
            )]),
            cover: None,
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let book_id = state.editor.as_ref().unwrap().book_id;
    state.received_lookup(
        book_id,
        query,
        Downloaded {
            values: BTreeMap::from([("identifiers".into(), "isbn:9780143127741".into())]),
            ..Downloaded::default()
        },
    );
    let merged = state.editor.as_ref().unwrap().value("identifiers");
    assert_eq!(
        bindery_formats::split_identifier_pairs(merged).unwrap(),
        vec![
            ("isbn".to_owned(), "9780143127741".to_owned()),
            ("url".to_owned(), "https://example.com/book,1".to_owned()),
        ]
    );
}

#[test]
fn swap_title_author_preserves_multi_authors_blank_authors_and_auto_sorts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, "content").unwrap();
    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "The Odyssey".into(),
            authors: vec!["Alice".into(), "Bob".into()],
            fields: BTreeMap::new(),
            cover: None,
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let ed = state.editor.as_mut().unwrap();
    let orig_title_sort = ed.value("title_sort").to_owned();
    let orig_author_sort = ed.value("author_sort").to_owned();

    // First swap turns authors into title and title into authors, refreshing auto-derived sorts.
    ed.swap_title_author();
    assert_eq!(ed.value("title"), "Alice & Bob");
    assert_eq!(ed.value("authors"), "The Odyssey");
    assert_eq!(ed.value("title_sort"), "Alice & Bob");
    assert_eq!(ed.value("author_sort"), "Odyssey, The");

    // Second swap restores both authors as separate entries (not collapsed with "&&") and sorts.
    ed.swap_title_author();
    assert_eq!(ed.value("title"), "The Odyssey");
    assert_eq!(ed.value("authors"), "Alice & Bob");
    assert_eq!(
        bindery_formats::split_authors(ed.value("authors")),
        vec!["Alice", "Bob"]
    );
    assert_eq!(ed.value("title_sort"), orig_title_sort);
    assert_eq!(ed.value("author_sort"), orig_author_sort);

    // Custom manual sort values are preserved on swap.
    ed.set_field_text("title_sort", "Custom Title Sort".into());
    ed.set_field_text("author_sort", "Custom Author Sort".into());
    ed.swap_title_author();
    assert_eq!(ed.value("title_sort"), "Custom Title Sort");
    assert_eq!(ed.value("author_sort"), "Custom Author Sort");

    // Swapping when authors is blank still moves title into authors.
    ed.set_field_text("title", "Alice & Bob".into());
    ed.set_field_text("authors", String::new());
    ed.swap_title_author();
    assert_eq!(ed.value("title"), "");
    assert_eq!(
        bindery_formats::split_authors(ed.value("authors")),
        vec!["Alice", "Bob"]
    );
}

#[test]
fn unicode_case_folding_in_metadata_tags_completions_and_series() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, "content").unwrap();
    bindery_catalogue::add(
        &root,
        &src,
        &bindery_catalogue::Import {
            title: "Germinal".into(),
            authors: vec!["Émile Zola".into()],
            fields: BTreeMap::from([
                ("tags".into(), "Épopée".into()),
                ("series".into(), "Épopée".into()),
                ("series_index".into(), "2".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();

    // rank_completions and merge_field_value match Unicode case-insensitively.
    assert!(
        rank_completions(
            &["Épopée".into(), "Histoire".into()],
            &["épopée".into()],
            "",
            8,
        ) == vec!["Histoire"]
    );
    assert_eq!(
        merge_field_value("tags", "Épopée", "épopée", false, false, false),
        "Épopée"
    );
    assert_eq!(
        merge_field_value("authors", "Émile Zola", "émile zola", false, true, false),
        "Émile Zola"
    );

    let mut state = State::default();
    state.set_library(Library::open(&root).unwrap());
    state.edit();
    let ed = state.editor.as_mut().unwrap();
    assert!(ed.has_tag("épopée"));
    assert!(ed.has_tag("ÉPOPÉE"));
    ed.toggle_tag("épopée");
    assert_eq!(ed.value("tags"), "");

    // apply_choice does not clobber series_index when series differs only in Unicode case.
    ed.apply_choice("series", "épopée", Some(9.0), false);
    assert_eq!(ed.value("series_index"), "2");
}
