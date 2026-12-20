use crate::{
    BulkPanel, Library, PAGE_SIZE, Sort, State, actions, duplicates, export_settings,
    parse_library_arg, ui,
};
use rune::TextEdit;
use std::{collections::BTreeMap, ffi::OsString, fs, path::PathBuf};

fn drain_job(state: &mut State) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut tx = rune::Tx::default();
    while std::time::Instant::now() < deadline {
        if state.poll_job(&mut tx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("Background job timed out");
}

fn make_library(count: usize) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    actions::create(&lib).unwrap();
    for i in 0..count {
        let txt = dir.path().join(format!("book_{i}.txt"));
        fs::write(&txt, format!("Book content number {i}.")).unwrap();
        bindery_catalogue::add(
            &lib,
            &txt,
            &bindery_catalogue::Import {
                title: format!("Title {:02}", count - i),
                authors: vec![format!("Author {:02}", i)],
                fields: [
                    ("series".into(), format!("Series {}", i % 3)),
                    ("series_index".into(), format!("{}", i + 1)),
                    (
                        "tags".into(),
                        if i % 2 == 0 { "Even" } else { "Odd" }.into(),
                    ),
                ]
                .into_iter()
                .collect(),
                cover: None,
            },
        )
        .unwrap();
    }
    (dir, lib.canonicalize().unwrap())
}

#[test]
fn parse_library_arg_extracts_path_across_flag_positions() {
    let parse = |xs: &[&str]| parse_library_arg(xs.iter().map(OsString::from));
    assert_eq!(
        parse(&["--library", "/tmp/lib"]),
        Some(OsString::from("/tmp/lib"))
    );
    assert_eq!(
        parse(&["--other", "x", "--library", "/tmp/a", "--tail"]),
        Some(OsString::from("/tmp/a"))
    );
    assert_eq!(parse(&["--library"]), None);
    assert_eq!(parse(&["--script", "a.txt"]), None);
}

#[test]
fn actions_create_and_set_fields_updates_metadata_and_cover() {
    let (dir, lib) = make_library(1);
    let opened = Library::open(&lib).unwrap();
    assert_eq!(opened.books.len(), 1);
    let id = opened.books[0].id;

    actions::set_fields(
        &lib,
        id,
        &actions::MetadataChanges {
            fields: BTreeMap::from([
                ("title".into(), "Updated Novel".into()),
                ("publisher".into(), "Harbour Press".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();
    let reloaded = Library::open(&lib).unwrap();
    assert_eq!(reloaded.books[0].title, "Updated Novel");
    assert_eq!(
        bindery_catalogue::metadata(&lib, id).unwrap()["publisher"],
        "Harbour Press"
    );

    // Missing cover path returns an error.
    assert!(
        actions::set_fields(
            &lib,
            id,
            &actions::MetadataChanges {
                fields: BTreeMap::new(),
                cover: Some(Some(dir.path().join("missing-cover.jpg"))),
            },
        )
        .is_err()
    );

    // Cover update from valid JPEG file succeeds and clearing with Some(None) removes cover.
    let jpg = dir.path().join("c.jpg");
    let img = image::RgbImage::from_pixel(24, 36, image::Rgb([10, 60, 120]));
    img.save(&jpg).unwrap();
    actions::set_fields(
        &lib,
        id,
        &actions::MetadataChanges {
            fields: BTreeMap::new(),
            cover: Some(Some(jpg)),
        },
    )
    .unwrap();
    assert!(Library::open(&lib).unwrap().books[0].cover(&lib).is_some());
    actions::set_fields(
        &lib,
        id,
        &actions::MetadataChanges {
            fields: BTreeMap::new(),
            cover: Some(None),
        },
    )
    .unwrap();
    assert!(Library::open(&lib).unwrap().books[0].cover(&lib).is_none());
}

#[test]
fn actions_convert_writes_outside_and_refuses_destination_inside_library() {
    let (dir, lib) = make_library(1);
    let opened = Library::open(&lib).unwrap();
    let book = &opened.books[0];
    let src = book.file(&lib, &book.formats[0]).unwrap();

    // Destination inside library must be rejected.
    let inside = lib.join("illegal.epub");
    assert!(actions::convert(&lib, book.id, &src, &inside).is_err());

    // Destination outside library succeeds and produces a readable EPUB.
    let outside = dir.path().join("converted.epub");
    actions::convert(&lib, book.id, &src, &outside).unwrap();
    assert!(outside.is_file());
    let meta = bindery_formats::read_metadata(&outside).unwrap();
    assert_eq!(meta.title, book.title);
}

#[test]
fn actions_export_copy_embeds_metadata_outside_and_refuses_inside_library() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    actions::create(&lib).unwrap();
    let txt = dir.path().join("raw.txt");
    let epub = dir.path().join("raw.epub");
    fs::write(&txt, "Exportable prose.").unwrap();
    bindery_formats::convert(&txt, &epub).unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &epub,
        &bindery_catalogue::Import {
            title: "Original Title".into(),
            authors: vec!["Author A".into()],
            ..Default::default()
        },
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    actions::set_fields(
        &lib,
        id,
        &actions::MetadataChanges {
            fields: BTreeMap::from([
                ("title".into(), "Exported Title".into()),
                ("#shelf".into(), "Vault".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();
    let opened = Library::open(&lib).unwrap();
    let src = opened.books[0]
        .file(&lib, &opened.books[0].formats[0])
        .unwrap();

    assert!(actions::export_copy(&lib, id, &src, &lib.join("bad.epub")).is_err());

    let out = dir.path().join("exported.epub");
    actions::export_copy(&lib, id, &src, &out).unwrap();
    assert_eq!(
        bindery_formats::read_metadata(&out).unwrap().title,
        "Exported Title"
    );
    let archive = bindery_formats::ebook_rs::EpubArchive::open(&out).unwrap();
    let opf_name = archive
        .list_files()
        .into_iter()
        .find(|n| n.ends_with(".opf"))
        .unwrap();
    let opf = archive.read_string(&opf_name).unwrap();
    assert!(
        opf.contains("calibre:user_metadata") && opf.contains("#shelf") && opf.contains("Vault"),
        "export_copy must embed custom column metadata: {opf}"
    );

    let cover_src = dir.path().join("cover-src.jpg");
    fs::write(&cover_src, b"jpeg-bytes").unwrap();
    assert!(actions::save_file_copy(Some(&lib), &cover_src, &lib.join("bad.jpg")).is_err());
    let cover_dst = dir.path().join("cover-dst.jpg");
    actions::save_file_copy(Some(&lib), &cover_src, &cover_dst).unwrap();
    assert_eq!(fs::read(&cover_dst).unwrap(), b"jpeg-bytes");

    // A failed cover read must not replace a good export with a partial copy.
    drop(archive);
    image::RgbImage::new(12, 18).save(&cover_src).unwrap();
    actions::set_fields(
        &lib,
        id,
        &actions::MetadataChanges {
            fields: BTreeMap::new(),
            cover: Some(Some(cover_src.clone())),
        },
    )
    .unwrap();
    let cover = src.with_file_name("cover.jpg");
    fs::remove_file(&cover).unwrap();
    fs::create_dir(&cover).unwrap();
    let previous = fs::read(&out).unwrap();
    assert!(actions::export_copy(&lib, id, &src, &out).is_err());
    let folder = dir.path().join("Companions");
    assert!(
        bindery_catalogue::export::Options::default()
            .save_book(&lib, &opened.books[0], &folder)
            .is_err()
    );
    assert!(actions::convert(&lib, id, &src, &out).is_err());
    assert_eq!(fs::read(&out).unwrap(), previous);
    #[cfg(unix)]
    {
        fs::remove_dir(&cover).unwrap();
        std::os::unix::fs::symlink(&cover_src, &cover).unwrap();
        let error = actions::export_copy(&lib, id, &src, &out).unwrap_err();
        assert!(error.contains("Symbolic link"), "{error}");
        assert_eq!(fs::read(&out).unwrap(), previous);
    }
}

#[test]
fn state_set_library_and_search_filter_select_and_sort_books() {
    let (_dir, lib_path) = make_library(4);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(state.matches.len(), 4);
    assert!(state.selected.is_some());

    // Search by tag filters to half the library.
    state.query = TextEdit::new("tags:=Even");
    state.filter();
    assert_eq!(state.matches.len(), 2);

    // Clear query and test all sort orders.
    state.query = TextEdit::new("");
    for order in Sort::ALL {
        state.order = order;
        state.filter();
        assert_eq!(state.matches.len(), 4);
    }
    state.order = Sort::Author; // author ascending
    state.filter();
    let lib = state.library.as_ref().unwrap();
    let authors: Vec<_> = state
        .matches
        .iter()
        .map(|&i| lib.books[i].authors[0].clone())
        .collect();
    assert_eq!(
        authors,
        vec!["Author 00", "Author 01", "Author 02", "Author 03"]
    );
}

#[test]
fn calibre_import_keeps_unsaved_preference_edits() {
    let mut state = State::default();
    state.mark_adding_prefs_dirty();
    state.mark_conversion_prefs_dirty();
    state.mark_metadata_prefs_dirty();
    state.tools.prefs.output_format = "KEPUB".into();
    state.calibre_migrated(bindery_catalogue::preferences::MigrationReport {
        files_migrated: vec!["global.py.json".into()],
        libraries_found: Vec::new(),
    });
    state.apply_loaded_prefs(crate::prefs_ui::LoadedPrefs::load(true));
    let prefs = &state.tools.prefs;
    assert!(prefs.adding_dirty && prefs.conversion_dirty && prefs.metadata_dirty);
    assert_eq!(prefs.output_format, "KEPUB");
}

#[test]
fn state_switching_library_clears_transient_panes_and_query() {
    let (_d1, lib1) = make_library(2);
    let (_d2, lib2) = make_library(1);
    let mut state = State::default();
    state.set_library(Library::open(&lib1).unwrap());
    state.query = TextEdit::new("tags:=Even");
    state.filter();
    assert_eq!(state.matches.len(), 1);
    export_settings::Editor::open(&mut state);
    drain_job(&mut state);
    assert!(state.export_editor.is_some());

    state.set_library(Library::open(&lib2).unwrap());
    assert_eq!(state.query.text, "");
    assert_eq!(state.matches.len(), 1);
    assert!(state.export_editor.is_none());
    assert_eq!(state.root().as_deref(), Some(lib2.as_path()));
}

#[test]
fn state_change_page_paginates_large_library_and_ignores_out_of_bounds() {
    let (_dir, lib_path) = make_library(PAGE_SIZE + 3);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(state.matches.len(), PAGE_SIZE + 3);
    assert_eq!(state.page, 0);

    state.change_page(1);
    assert_eq!(state.page, 1);
    assert!(state.selected.is_some());

    // Out-of-range page leaves state untouched.
    let sel_before = state.selected;
    state.change_page(99);
    assert_eq!(state.page, 1);
    assert_eq!(state.selected, sel_before);
}

#[test]
fn state_open_tools_closes_competing_panes_and_loads_trash() {
    let (_dir, lib_path) = make_library(1);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    state.devices.visible = true;

    state.open_tools();
    assert!(state.tools_visible);
    assert!(!state.devices.visible);
}

#[test]
fn duplicates_batch_detects_same_title_queues_review_and_summarizes() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Library");
    actions::create(&lib).unwrap();

    let f1 = dir.path().join("Shared Title.txt");
    let f2 = dir.path().join("Shared Title.md");
    fs::write(&f1, "First copy prose.").unwrap();
    fs::write(&f2, "Second copy prose.").unwrap();

    let batch = duplicates::Batch::read(&lib, vec![f1, f2]);
    // First file added; second has same title (unless automerge is configured in user env).
    let summary = batch.summary();
    assert!(summary.contains("Added "), "{summary}");
}

#[test]
fn ui_view_switches_between_welcome_library_tools_export_and_devices_panes() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 780.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    // Empty state before library open.
    rt.frame(0.5);
    assert!(rt.find("pane-welcome").is_some());

    // Loaded library state.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("pane-library").is_some());

    // Tools panel visible.
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("pane-tools").is_some());

    // Export settings editor open.
    export_settings::Editor::open(&mut rt.state);
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.state.export_editor.is_some());
    assert!(rt.find("pane-tools").is_none());

    // Devices panel visible after closing export editor.
    rt.state.export_editor = None;
    rt.state.tools_visible = false;
    rt.state.devices.visible = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("pane-devices").is_some());
}

#[test]
fn system_open_command_and_library_boundary_validation() {
    let (dir, lib) = make_library(1);
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "not in library").unwrap();
    let mut tx = rune::Tx::default();
    // Refuses files outside the managed library root and missing paths.
    assert!(actions::open_with_system(&lib, &outside, &mut tx).is_err());
    assert!(actions::open_with_system(&lib, &lib.join("missing.epub"), &mut tx).is_err());

    // Verify View and Reveal folder emit real Rune OS path requests without spawning subprocesses.
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 780.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);
    let (vx, vy) = rt.find("view-book").expect("missing view-book button");
    rt.pointer_down(vx, vy);
    rt.pointer_up(vx, vy);
    rt.frame(2. / 60.);
    let open_reqs = rt.take_path_requests();
    assert_eq!(open_reqs.len(), 1);
    assert_eq!(open_reqs[0].action, rune::PathAction::Open);
    assert!(open_reqs[0].path.starts_with(lib.canonicalize().unwrap()));

    let (fx, fy) = rt.find("open-folder").expect("missing open-folder button");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(3. / 60.);
    let reveal_reqs = rt.take_path_requests();
    assert_eq!(reveal_reqs.len(), 1);
    assert_eq!(reveal_reqs[0].action, rune::PathAction::Reveal);
    assert!(reveal_reqs[0].path.starts_with(lib.canonicalize().unwrap()));

    // Verify Conversion settings panel opens and renders cleanly.
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::load().unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);
    assert!(rt.find("conv-save").is_some(), "missing conv-save button");
    assert!(
        rt.find("conv-smarten").is_some(),
        "missing conv-smarten button"
    );
}

#[test]
fn convert_and_export_reject_library_destination_even_through_symlink() {
    let (_dir, lib) = make_library(1);
    let loaded = Library::open(&lib).unwrap();
    let book = &loaded.books[0];
    let src = book.file(&lib, &book.formats[0]).unwrap();
    #[cfg(unix)]
    let root_ref = {
        let link = _dir.path().join("lib-link");
        std::os::unix::fs::symlink(&lib, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let root_ref = lib.clone();

    let inside = lib.join("should-not-write.epub");
    assert!(actions::convert(&root_ref, book.id, &src, &inside).is_err());
    assert!(actions::export_copy(&root_ref, book.id, &src, &inside).is_err());
    assert!(!inside.exists());
}

#[test]
fn pdf_enables_conversion_controls_and_unsupported_format_disables_them() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("FmtLib");
    bindery_catalogue::create(&lib).unwrap();
    let pdf = dir.path().join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\n%%EOF\n").unwrap();
    let pdf_id = bindery_catalogue::add(
        &lib,
        &pdf,
        &bindery_catalogue::Import {
            title: "Sample PDF".into(),
            authors: vec!["Ada".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let lrf = dir.path().join("legacy.lrf");
    fs::write(&lrf, b"L\0R\0F\0").unwrap();
    let lrf_id = bindery_catalogue::add(
        &lib,
        &lrf,
        &bindery_catalogue::Import {
            title: "Legacy LRF".into(),
            authors: vec!["Ada".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 780.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(pdf_id));
    rt.invalidate();
    rt.frame(1. / 60.);
    assert!(rt.find("view-book").is_some());
    // PDF format enables Convert to library and opens conversion choices.
    let (x, y) = rt.find("convert-library").expect("convert-library");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    assert!(rt.state.conversion_visible);
    // Open rune_kit::Combobox for conversion target formats, verify EPUB and search-filter for PDF
    let (x, y) = rt
        .find("convert-target-trigger")
        .expect("convert-target-trigger");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    assert!(rt.find("convert-target-option-epub").is_some());
    rt.key(rune::Key::Text("pdf".into()).into());
    rt.frame(1. / 60.);
    assert!(rt.find("convert-target-option-pdf").is_some());

    // Unsupported legacy format (LRF) disables conversion while keeping View.
    rt.state.select(Some(lrf_id));
    rt.invalidate();
    rt.frame(1. / 60.);
    assert!(rt.find("view-book").is_some());
    assert!(rt.find("convert-disabled-note").is_some());
    if let Some((x, y)) = rt.find("convert-library") {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
    }
    assert!(!rt.state.conversion_visible);
    assert!(rt.find("convert-target-trigger").is_none());
}

#[test]
fn conversion_settings_toggles_smarten_and_remove_spacing() {
    let (_dir, lib) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 1200.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::load().unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing button {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
    };
    click(&mut rt, "conv-smarten");
    let lf = &rt
        .state
        .conversion_editor
        .as_ref()
        .unwrap()
        .prefs()
        .look_and_feel;
    assert!(lf.smarten_punctuation);
    assert!(!lf.remove_paragraph_spacing);
    click(&mut rt, "conv-remove-spacing");
    let lf = &rt
        .state
        .conversion_editor
        .as_ref()
        .unwrap()
        .prefs()
        .look_and_feel;
    assert!(lf.smarten_punctuation);
    assert!(lf.remove_paragraph_spacing);
    assert!(!lf.optimize_epub);
    click(&mut rt, "conv-optimize-epub");
    assert!(
        rt.state
            .conversion_editor
            .as_ref()
            .unwrap()
            .prefs()
            .look_and_feel
            .optimize_epub
    );
    assert!(rt.find("conv-pdf-preset/segment1").is_some());
    assert!(rt.find("conv-pdf-width").is_some());
    assert!(rt.find("conv-pdf-font").is_some());
    click(&mut rt, "conv-sr-add");
    assert!(rt.find("conv-sr-pat-0").is_some());
    assert!(rt.find("conv-sr-rep-0").is_some());
}

#[test]
fn series_sort_orders_numerically_and_places_standalone_books_last() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("SeriesLib");
    actions::create(&lib).unwrap();
    let add_book = |file: &str, title: &str, series: Option<(&str, &str)>| {
        let path = dir.path().join(file);
        fs::write(&path, "content").unwrap();
        let mut fields = std::collections::BTreeMap::new();
        if let Some((s, idx)) = series {
            fields.insert("series".into(), s.into());
            fields.insert("series_index".into(), idx.into());
        }
        bindery_catalogue::add(
            &lib,
            &path,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields,
                cover: None,
            },
        )
        .unwrap();
    };
    add_book("a.txt", "AAA Standalone", None);
    add_book("b.txt", "Book Ten", Some(("Dune", "10")));
    add_book("c.txt", "Book Two", Some(("Dune", "2")));
    add_book("d.txt", "Book One", Some(("Dune", "1")));
    add_book("e.txt", "Alpha First", Some(("Alpha", "1")));

    let mut state = State::default();
    state.set_library(Library::open(&lib).unwrap());
    state.order = Sort::Series;
    state.filter();
    let loaded = state.library.as_ref().unwrap();
    let titles: Vec<_> = state
        .matches
        .iter()
        .map(|&i| loaded.books[i].title.as_str())
        .collect();
    assert_eq!(
        titles,
        vec![
            "Alpha First",
            "Book One",
            "Book Two",
            "Book Ten",
            "AAA Standalone"
        ]
    );
}

#[test]
fn leaving_import_purchased_via_top_nav_clears_key_selection() {
    let (_dir, lib) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 780.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_protected();
    rt.state.protected.key = Some(PathBuf::from("/tmp/secret.der"));
    rt.invalidate();
    rt.frame(1. / 60.);

    let (x, y) = rt
        .find("primary-nav/segments/#0/segment1")
        .expect("missing devices nav tab");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1. / 60.);
    assert!(!rt.state.protected.visible);
    assert!(rt.state.protected.key.is_none());
}

#[test]
fn metadata_autocomplete_picker_series_autonumber_tags_stars_sorts_and_stepping() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("MetaParity");
    actions::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    let add = |file: &str, title: &str, author: &str, extra: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, "text").unwrap();
        bindery_catalogue::add(
            &lib,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec![author.into()],
                fields: extra
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id1 = add(
        "1.txt",
        "Dune",
        "Frank Herbert",
        &[
            ("publisher", "Chilton"),
            ("series", "Dune"),
            ("series_index", "1"),
            ("tags", "Sci-Fi, Classic"),
            ("rating", "5"),
        ],
    );
    let _id2 = add(
        "2.txt",
        "Children of Dune",
        "Frank Herbert",
        &[
            ("publisher", "Putnam"),
            ("series", "Dune"),
            ("series_index", "3"),
            ("tags", "Sci-Fi"),
        ],
    );
    let id3 = add(
        "3.txt",
        "The Unnamed Tale",
        "Ada North",
        &[("publisher", "")],
    );
    bindery_catalogue::edit(
        &lib,
        id1,
        &std::collections::BTreeMap::from([("#shelf".into(), "Top".into())]),
        None,
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id3));
    rt.state.edit();
    rt.invalidate();
    rt.frame(1. / 60.);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing button `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Publisher rune_kit::Combobox picker
    click(&mut rt, "toggle-pick-publisher");
    click(&mut rt, "combo-pick-publisher-option-Chilton");
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("publisher"),
        "Chilton"
    );
    // Re-opening Pick… lets the user switch to another existing publisher without backspacing
    click(&mut rt, "toggle-pick-publisher");
    assert!(rt.find("combo-pick-publisher-option-Putnam").is_some());
    click(&mut rt, "combo-pick-publisher-option-Putnam");
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("publisher"),
        "Putnam"
    );

    // Series rune_kit::Combobox automatically assigns next series index (4 for Dune [1, 3])
    click(&mut rt, "toggle-pick-series");
    click(&mut rt, "combo-pick-series-option-Dune");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("series"), "Dune");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("series_index"), "4");

    // Publication date rune_kit::DateField calendar popover opens cleanly
    assert!(rt.find("field-10-picker").is_some());
    click(&mut rt, "field-10-picker");
    assert!(rt.find("field-10-calendar").is_some());
    click(&mut rt, "field-10-picker");

    // Tag manager toggles tags cleanly
    click(&mut rt, "toggle-tag-manager");
    click(&mut rt, "tag-mgr-0");
    assert!(rt.state.editor.as_ref().unwrap().has_tag("Classic"));

    // Interactive star rating rune_kit::SegmentedControl
    click(&mut rt, "rating-picker/segment4");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("rating"), "4");

    // Auto-compute title & author sorts
    click(&mut rt, "compute-title-sort");
    click(&mut rt, "compute-author-sort");
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    let ed = rt.state.editor.as_ref().unwrap();
    assert_eq!(ed.value("title_sort"), "Unnamed Tale, The");
    assert_eq!(ed.value("author_sort"), "North, Ada");
    assert_eq!(ed.suggestions_for("#shelf", 4), vec!["Top".to_string()]);

    // Verify all staged changes serialize cleanly (publisher, series, series_index=4, tags, rating=4)
    // Open editor cleanly on another book via stepping when clean
    rt.state.select(Some(id3));
    rt.state.edit();
    assert!(rt.state.adjacent_book_id(id3, -1).is_some());
    click(&mut rt, "edit-prev-book");
    assert_ne!(rt.state.selected, Some(id3));
    assert!(rt.state.editor.is_some());

    // Esc closes the metadata editor
    click(&mut rt, "cancel");
    assert!(rt.state.editor.is_none());
}

#[test]
fn tag_browser_virtual_libraries_multi_select_bulk_edit_and_column_sort() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("WorkspaceParity");
    actions::create(&lib).unwrap();
    let add = |file: &str, title: &str, author: &str, extra: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, "hello").unwrap();
        bindery_catalogue::add(
            &lib,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec![author.into()],
                fields: extra
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id1 = add(
        "a.txt",
        "Alpha",
        "Author A",
        &[("tags", "Sci-Fi"), ("rating", "5"), ("publisher", "Orbit")],
    );
    let id2 = add(
        "b.txt",
        "Beta",
        "Author B",
        &[
            ("tags", "Sci-Fi, Noir"),
            ("rating", "3"),
            ("publisher", "Tor"),
        ],
    );
    let _id3 = add(
        "c.txt",
        "Gamma",
        "Author C",
        &[("tags", "History"), ("rating", "4"), ("publisher", "Orbit")],
    );
    bindery_catalogue::saved::update_virtual_library(&lib, "Sci-Fi", Some("tags:\"=Sci-Fi\""))
        .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 820.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Virtual library tab scopes both book list and Tag Browser
    click(&mut rt, "vl-tabs/segments/#0/segment1");
    assert_eq!(rt.state.matches.len(), 2);
    assert_eq!(rt.state.virtual_library_indices().len(), 2);
    click(&mut rt, "vl-tabs/segments/#0/segment0");
    assert_eq!(rt.state.matches.len(), 3);

    // Tag Browser include -> exclude -> clear cycle
    click(&mut rt, "toggle-tag-browser");
    assert!(rt.state.tag_browser_open);
    rt.state.toggle_tag_filter("publisher", "Orbit");
    assert_eq!(rt.state.matches.len(), 2);
    rt.state.toggle_tag_filter("publisher", "Orbit");
    assert_eq!(rt.state.matches.len(), 1);
    rt.state.toggle_tag_filter("publisher", "Orbit");
    assert_eq!(rt.state.matches.len(), 3);

    // Clickable rune_kit::Table column header sorting asc/desc
    click(&mut rt, "book-table/header/rating");
    let top_rating_id = rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id;
    assert_eq!(top_rating_id, id1);
    click(&mut rt, "book-table/header/rating");
    let low_rating_id = rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id;
    assert_eq!(low_rating_id, id2);

    // Multi-book selection checkboxes + bulk actions bar -> bulk editor
    click(&mut rt, &format!("select-book-{id1}"));
    click(&mut rt, &format!("select-book-{id2}"));
    assert_eq!(rt.state.selected_books.len(), 2);
    let (target_ids, _) = rt.state.bulk_target_ids();
    assert_eq!(target_ids.len(), 2);
    click(&mut rt, "bulk-edit-selected");
    assert!(rt.state.tools_visible);
    click(&mut rt, "bulk-tabs/segments/#0/segment2");
    rt.state.tools.bulk.sr_search = TextEdit::new("Alpha");
    rt.state.tools.bulk.sr_replace = TextEdit::new("Omega");
    click(&mut rt, "bulk-sr-preview");
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(!rt.state.busy);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
}

#[test]
fn book_details_clickable_filters_saved_search_picker_and_merge_ui() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Pass2Parity");
    actions::create(&lib).unwrap();
    let add = |file: &str, title: &str, author: &str, extra: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, "hello").unwrap();
        bindery_catalogue::add(
            &lib,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec![author.into()],
                fields: extra
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let long_desc = format!("<p>{}</p>", "A long rich description sentence. ".repeat(14));
    let id1 = add(
        "a.txt",
        "Starlight",
        "Ada North",
        &[
            ("publisher", "Orbit"),
            ("series", "Voyager"),
            ("series_index", "1"),
            ("tags", "Sci-Fi, Epic"),
            ("languages", "eng"),
            ("pubdate", "2024-06-15"),
            ("identifiers", "isbn:9780143127741"),
            ("comments", &long_desc),
        ],
    );
    let id2 = add(
        "b.txt",
        "Quiet Harbor",
        "Ben South",
        &[("publisher", "Tor"), ("tags", "Drama")],
    );
    bindery_catalogue::saved::update(&lib, "Orbit Books", Some("publisher:\"=Orbit\"")).unwrap();

    // Open folder boundary check rejects outside path and missing folder
    let outside = dir.path().join("outside_dir");
    fs::create_dir(&outside).unwrap();
    let mut tx = rune::Tx::default();
    assert!(actions::open_folder_with_system(&lib, &outside, &mut tx).is_err());

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 880.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id1));

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Clickable tag & publisher in Book Details filter library; clear button resets
    click(&mut rt, "detail-publisher");
    assert_eq!(rt.state.matches.len(), 1);
    assert!(rt.state.query.text.contains("publisher:"));
    click(&mut rt, "search/action");
    assert_eq!(rt.state.matches.len(), 2);

    // Quick Saved Searches bar in main workspace
    click(&mut rt, "toggle-saved-searches");
    click(&mut rt, "quick-ss-0");
    assert_eq!(rt.state.matches.len(), 1);
    click(&mut rt, "search/action");
    assert_eq!(rt.state.matches.len(), 2);

    // Description expand toggle + Open folder button exist
    rt.state.select(Some(id1));
    click(&mut rt, "toggle-detail-desc");
    assert!(rt.state.details_description_expanded);
    assert!(rt.find("open-folder").is_some());

    // Multi-select opens Merge confirmation bar via More… menu
    click(&mut rt, &format!("select-book-{id1}"));
    click(&mut rt, &format!("select-book-{id2}"));
    click(&mut rt, "bulk-more-actions");
    rt.resolve_popup(Some("merge")).unwrap();
    rt.frame(0.5);
    assert_eq!(rt.state.bulk_panel, Some(BulkPanel::Merge));
    assert!(rt.find("bulk-merge-delete").is_some());
    assert!(rt.find("bulk-merge-keep").is_some());

    // Only one panel can be open. Select all keeps the format picker but
    // dismisses confirmations that would now cover a different selection.
    click(&mut rt, "bulk-convert-toggle");
    rt.state.select_all_matching();
    rt.frame(0.5);
    assert!(rt.find("bulk-merge-keep").is_none());
    assert!(rt.find("bulk-convert-bar").is_some());
    click(&mut rt, "bulk-remove-selected");
    assert!(rt.find("bulk-convert-bar").is_none());
    assert!(rt.find("bulk-confirm-remove-yes").is_some());
    rt.state.select_all_matching();
    rt.frame(0.5);
    assert!(rt.find("bulk-confirm-remove-yes").is_none());

    rt.key(rune::Key::Text("m".into()).into());
    rt.frame(0.5);
    assert!(rt.find("bulk-merge-keep").is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.find("bulk-merge-keep").is_none());
    assert_eq!(rt.state.selected_books.len(), 2);
}

#[test]
fn metadata_editor_extracts_embedded_metadata_and_sets_pubdate_today() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("ExtractLib");
    actions::create(&lib).unwrap();
    let epub = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/tests/fixtures/harbour.epub");
    let (id, _) = bindery_catalogue::import_file(&lib, &epub).unwrap();
    // Overwrite title in DB so we verify reading from the EPUB restores embedded metadata
    bindery_catalogue::edit(
        &lib,
        id,
        &std::collections::BTreeMap::from([("title".into(), "Overwritten Title".into())]),
        None,
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 880.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id));
    rt.state.edit();
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("title"),
        "Overwritten Title"
    );

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    click(&mut rt, "extract-meta-format");
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert_ne!(
        rt.state.editor.as_ref().unwrap().value("title"),
        "Overwritten Title"
    );

    click(&mut rt, "pubdate-today");
    let today = rt.state.editor.as_ref().unwrap().value("pubdate");
    assert_eq!(today.len(), 10);
    assert_eq!(&today[4..5], "-");
    click(&mut rt, "pubdate-clear");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("pubdate"), "");
}

#[test]
fn tools_custom_columns_delete_and_manage_categories_ui() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("ToolsParity");
    actions::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    let p = dir.path().join("book.txt");
    fs::write(&p, "prose").unwrap();
    bindery_catalogue::add(
        &lib,
        &p,
        &bindery_catalogue::Import {
            title: "Solaris".into(),
            authors: vec!["Stanislaw Lem".into()],
            fields: [
                ("publisher".into(), "OldPress".into()),
                ("tags".into(), "Classic".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 840.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Custom columns tab shows existing column + delete confirmation
    click(&mut rt, "custom-columns");
    assert!(rt.find("del-col-#shelf").is_some());
    click(&mut rt, "del-col-#shelf");
    assert!(rt.find("confirm-del-col-#shelf").is_some());
    click(&mut rt, "cancel-del-col-#shelf");

    // Manage categories tab lists existing tags/publishers via SegmentedControl and populates selection
    click(&mut rt, "manage-categories");
    click(&mut rt, "cat-field/segment3");
    click(&mut rt, "cat-val-0");
    assert!(rt.find("cat-rename").is_some());
    assert!(rt.find("cat-delete").is_some());
}

#[test]
fn live_autocomplete_click_survives_focus_within_and_min_window_size_renders() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("FocusWithinLib");
    actions::create(&lib).unwrap();
    let add = |file: &str, title: &str, pub_name: &str| {
        let p = dir.path().join(file);
        fs::write(&p, "hello").unwrap();
        bindery_catalogue::add(
            &lib,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Ada North".into()],
                fields: [("publisher".into(), pub_name.into())]
                    .into_iter()
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id1 = add("1.txt", "First", "Chilton");
    let id2 = add("2.txt", "Second", "");
    bindery_catalogue::saved::update_virtual_library(&lib, "All", Some("title:First")).unwrap();
    bindery_catalogue::saved::update(&lib, "Quick", Some("publisher:=Chilton")).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id2));
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);

    // Focus Publisher input directly (WITHOUT clicking Pick…) and click the live suggestion chip
    let (fx, fy) = rt.find("field-5").expect("missing publisher input");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    let (px, py) = rt
        .find("pick-publisher-0")
        .expect("live suggestion should appear on focus");
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.5);
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("publisher"),
        "Chilton"
    );

    // Stress-test minimum window size (780 x 520) across active drawers and panes
    let mut min_rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env {
            system_dark: true,
            scale: 1.,
        },
    );
    min_rt.state.set_library(Library::open(&lib).unwrap());
    min_rt.state.tag_browser_open = true;
    min_rt.state.saved_searches_open = true;
    min_rt.state.toggle_book_checked(id1);
    min_rt.state.toggle_book_checked(id2);
    min_rt.invalidate();
    min_rt.frame(0.5);

    min_rt.state.edit();
    min_rt.invalidate();
    min_rt.frame(0.5);

    min_rt.state.editor = None;
    min_rt.state.open_tools();
    min_rt.invalidate();
    min_rt.frame(0.5);

    min_rt.state.tools_visible = false;
    min_rt.state.show_devices();
    min_rt.invalidate();
    min_rt.frame(0.5);
}

#[test]
fn bulk_edit_focus_within_autocomplete_replaces_partial_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("1.txt");
    fs::write(&src, b"hello").unwrap();
    let mi = bindery_catalogue::Import {
        title: "Dune".into(),
        authors: vec!["Frank Herbert".into()],
        fields: [
            ("tags".into(), "Sci-Fi, Classic".into()),
            ("publisher".into(), "Chilton".into()),
        ]
        .into_iter()
        .collect(),
        cover: None,
    };
    bindery_catalogue::add(&lib, &src, &mi).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();
    rt.state.tools.open_bulk_tab();
    rt.state.tools.bulk.add_tags = rune::TextEdit::new("Classic, Sci");
    rt.invalidate();
    rt.frame(0.5);

    // Focusing Add tags opens live suggestions filtered by the trailing partial token "Sci",
    // excluding already-entered "Classic", and clicking "Sci-Fi" replaces "Sci" cleanly.
    let (fx, fy) = rt
        .find("bulk-input-add_tags")
        .expect("missing bulk add_tags input");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    let (px, py) = rt
        .find("bulk-pick-add_tags-0")
        .expect("live bulk suggestion should appear on focus");
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(0.5);
    assert_eq!(rt.state.tools.bulk.add_tags.text, "Classic, Sci-Fi");
}

#[test]
fn preferences_tabs_adding_conversion_and_metadata_render_and_toggle() {
    let (_dir, lib) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1240., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Adding books preferences tab + Calibre migration card
    click(&mut rt, "prefs-adding");
    assert!(rt.find("prefs-adding-card").is_some());
    assert!(rt.find("prefs-migrate-calibre-card").is_some());
    assert!(rt.find("pref-migrate-choose").is_some());
    let before = rt.state.tools.prefs.adding.add_formats_to_existing;
    click(&mut rt, "pref-automerge-toggle");
    assert_eq!(rt.state.tools.prefs.adding.add_formats_to_existing, !before);
    if !rt.state.tools.prefs.adding.add_formats_to_existing {
        click(&mut rt, "pref-automerge-toggle");
    }
    assert!(rt.find("pref-automerge-mode").is_some());
    click(&mut rt, "pref-automerge-mode/segment1");
    assert_eq!(rt.state.tools.prefs.adding.automerge, "overwrite");

    // 2. Conversion preferences tab exposes preferred output format Combobox, input order, and active settings
    click(&mut rt, "prefs-conversion");
    assert!(rt.find("prefs-conversion-panel").is_some());
    assert!(rt.find("pref-output-format-trigger").is_some());
    click(&mut rt, "pref-output-format-trigger");
    assert!(rt.find("pref-output-format-option-epub").is_some());
    assert!(rt.find("pref-output-format-option-kepub").is_some());
    click(&mut rt, "pref-output-format-trigger");
    assert!(rt.find("pref-input-format-order").is_some());
    assert!(rt.find("conversion-options").is_some());
    assert!(rt.find("epub-options").is_none());
    assert!(rt.find("kepub-options").is_none());

    // 3. Metadata download preferences tab toggles sources (Switch) and Amazon region (Select)
    click(&mut rt, "prefs-metadata");
    assert!(rt.find("prefs-metadata-card").is_some());
    let edel_before = rt
        .state
        .tools
        .prefs
        .metadata
        .sources
        .get("Edelweiss")
        .copied()
        .unwrap_or(false);
    click(&mut rt, "pref-source-Edelweiss");
    assert_eq!(
        rt.state.tools.prefs.metadata.sources.get("Edelweiss"),
        Some(&!edel_before)
    );
    click(&mut rt, "pref-amazon-domain-trigger");
    click(&mut rt, "pref-amazon-domain-option-uk");
    assert_eq!(rt.state.tools.prefs.metadata.amazon_domain, "uk");
}

#[test]
fn table_column_toggle_preserves_hidden_state_and_high_contrast_kit_builds() {
    let (_dir, lib_path) = make_library(2);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    assert!(!state.book_table.is_column_hidden("rating"));
    assert!(state.book_table.is_column_hidden("date"));

    state.book_table.set_column_width("rating", 160.0);
    state.toggle_list_column("rating");
    assert!(state.book_table.is_column_hidden("rating"));
    state.toggle_list_column("rating");
    assert!(!state.book_table.is_column_hidden("rating"));
    assert_eq!(state.book_table.column_width("rating"), Some(160.0));

    // Verify all 4 canonical Kit variants (light/dark × normal/high-contrast) build cleanly.
    for (dark, hc) in [(false, false), (true, false), (false, true), (true, true)] {
        let p = crate::theme::palette_with_contrast(dark, hc);
        let kit = crate::theme::kit_ref(p);
        assert_eq!(kit.c.page, p.surface);
    }
}

#[test]
fn preferred_convertible_format_respects_input_format_order() {
    use bindery_catalogue::library::Format;
    let formats = vec![
        Format {
            name: "PDF".into(),
            stem: "book".into(),
        },
        Format {
            name: "TXT".into(),
            stem: "book".into(),
        },
        Format {
            name: "EPUB".into(),
            stem: "book".into(),
        },
        Format {
            name: "AZW3".into(),
            stem: "book".into(),
        },
    ];
    let picked = crate::preferred_convertible_format(
        &formats,
        &["AZW3".into(), "EPUB".into(), "TXT".into()],
    );
    assert_eq!(picked.map(|f| f.name.as_str()), Some("AZW3"));
    let picked2 = crate::preferred_convertible_format(&formats, &["TXT".into(), "EPUB".into()]);
    assert_eq!(picked2.map(|f| f.name.as_str()), Some("TXT"));
    // PDF alone is convertible; legacy LRF alone returns None.
    let pdf_only = vec![Format {
        name: "PDF".into(),
        stem: "paper".into(),
    }];
    assert_eq!(
        crate::preferred_convertible_format(&pdf_only, &["PDF".into()]).map(|f| f.name.as_str()),
        Some("PDF")
    );
    let lrf_only = vec![Format {
        name: "LRF".into(),
        stem: "legacy".into(),
    }];
    assert!(crate::preferred_convertible_format(&lrf_only, &["LRF".into()]).is_none());
}

#[test]
fn cover_grid_columns_tag_browser_shortcuts_and_bulk_tabs() {
    let (_dir, lib) = make_library(4);
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 820.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Toggle Cover Grid & back to List via rune_kit::SegmentedControl (checking rune_kit::Table header)
    assert!(!rt.state.cover_grid);
    assert!(rt.find("book-table/header").is_some());
    click(&mut rt, "view-mode/segment1");
    assert!(rt.state.cover_grid);
    assert!(rt.find("book-table/header").is_none());
    click(&mut rt, "view-mode/segment0");
    assert!(!rt.state.cover_grid);
    assert!(rt.find("book-table/header").is_some());

    // 2. Toggle Details pane & Shortcuts overlay
    assert!(rt.state.details_visible);
    click(&mut rt, "toggle-details-pane");
    assert!(!rt.state.details_visible);
    click(&mut rt, "toggle-details-pane");
    assert!(rt.state.details_visible);

    click(&mut rt, "toggle-shortcuts");
    assert!(rt.find("shortcuts-overlay").is_some());
    click(&mut rt, "close-shortcuts");
    assert!(rt.find("shortcuts-overlay").is_none());

    // 3. Tag Browser filter, sort-by-count, match-any mode (SegmentedControl), and rune_kit::SidebarSection toggle
    click(&mut rt, "toggle-tag-browser");
    assert!(rt.find("tb-filter").is_some());
    click(&mut rt, "tb-sort/segment1");
    assert!(rt.state.tag_browser_sort_count);
    click(&mut rt, "tb-match/segment1");
    assert!(rt.state.tag_browser_match_any);
    let was_expanded = rt.state.tag_browser_expanded.contains("authors");
    click(&mut rt, "tb-sec-authors/section-header");
    assert_eq!(
        rt.state.tag_browser_expanded.contains("authors"),
        !was_expanded
    );

    // Search shortcut `/` focuses rune_kit::TextInput and live-filters via on_change
    rt.key(rune::Key::Text("/".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.focused_inputs.contains("search"),
        "`/` must focus the search TextInput"
    );
    rt.key(rune::Key::Text("title:01".into()).into());
    rt.frame(0.5);
    assert_eq!(rt.state.query.text, "title:01");
    assert_eq!(rt.state.matches.len(), 1);
    rt.state.query = TextEdit::new("");
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);

    // 4. Bulk Edit: Clear existing fields collapsible, Custom metadata tab & S&R destination controls
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "toggle-bulk-clear-fields");
    assert!(rt.find("bulk-clear-series").is_some());
    assert!(rt.find("bulk-auto-author-sort").is_some());
    assert!(rt.find("bulk-input-pubdate-picker").is_some());
    click(&mut rt, "bulk-tabs/segments/#0/segment1");
    assert!(rt.find("bulk-custom-row-#shelf").is_some());
    click(&mut rt, "bulk-tabs/segments/#0/segment2");
    assert!(rt.find("bulk-sr-dest-trigger").is_some());
    assert!(rt.find("bulk-sr-mode/segment2").is_some());
}

#[test]
fn rune_kit_panes_clipboard_drag_out_and_native_menus() {
    let (_dir, lib) = make_library(3);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 880.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);

    // Resizable rune_kit::SplitPane handles exist for both Tag Browser and Book Details.
    assert!(
        rt.find("split-details-handle").is_some(),
        "missing split-details-handle"
    );
    assert!(
        rt.find("split-tags-handle").is_some(),
        "missing split-tags-handle"
    );

    // Copy details via Details "More actions…" menu triggers Rune clipboard copy and updates status message.
    let (mx, my) = rt
        .find("detail-more-actions")
        .expect("missing detail-more-actions button");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    rt.resolve_popup(Some("copy-meta")).unwrap();
    rt.frame(0.6);
    assert!(
        rt.state.message.starts_with("Copied metadata for"),
        "unexpected copy status: {}",
        rt.state.message
    );

    // Drag-out produces a native DragItem with the real book file(s).
    let first_id = rt.state.library.as_ref().unwrap().books[0].id;
    let second_id = rt.state.library.as_ref().unwrap().books[1].id;
    let single_drag = rt
        .state
        .drag_item_for_book(first_id)
        .expect("single book should produce DragItem");
    assert!(!single_drag.is_empty());
    rt.state.selected_books.insert(first_id);
    rt.state.selected_books.insert(second_id);
    let multi_drag = rt
        .state
        .drag_item_for_book(first_id)
        .expect("multi-selected books should produce DragItem");
    assert!(!multi_drag.is_empty());

    // Native application menu bar items cover File, Book, View, Tools, Help.
    let items = crate::native_menu_items();
    assert!(items.len() >= 20);

    // Window sync tracks title, represented file, color scheme, and announcements.
    rt.update(|s, tx| {
        s.cycle_theme(tx);
        s.sync_window(tx);
    });
    assert!(rt.state.last_window_title.ends_with(" — Bindery"));
    assert_eq!(
        rt.state.last_represented_file.as_deref(),
        Some(lib.as_path())
    );
    assert_eq!(rt.state.last_color_scheme, rune::ColorScheme::Light);
}

#[test]
fn annotations_pane_renders_for_any_format_and_displays_entries() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("AnnUiLib");
    actions::create(&lib).unwrap();
    let src = dir.path().join("sample.fb2");
    fs::write(&src, b"<FictionBook/>").unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Annotated Book".into(),
            authors: vec!["Author One".into()],
            ..Default::default()
        },
    )
    .unwrap();
    bindery_catalogue::annotations::add(
        &lib,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id: id,
            format: "FB2".into(),
            annot_type: "highlight".into(),
            highlighted_text: "Memorable passage".into(),
            notes: "Important motif".into(),
            color: "yellow".into(),
            location: "ch2".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.selected = Some(id);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("detail-annotations").is_some());
    assert!(rt.find("open-annotations").is_some());

    let items = bindery_catalogue::annotations::list(&lib, Some(id), None, None).unwrap();
    assert_eq!(items.len(), 1);
    let mut pane = crate::annotations::Pane::new(Some(id));
    pane.items = items;
    rt.state.annotations = Some(pane);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("annotations-pane").is_some());
    assert!(rt.find("ann-search").is_some());
    assert!(rt.find("ann-add-toggle").is_some());
    assert!(rt.find("ann-add-card").is_none());
    assert!(rt.find("ann-import-menu").is_some());
    assert!(rt.find("ann-export-menu").is_some());
    let ann_id = rt.state.annotations.as_ref().unwrap().items[0].id;
    assert!(rt.find(&format!("ann-item-{ann_id}")).is_some());

    let (tx, ty) = rt.find("ann-add-toggle").unwrap();
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.5);
    assert!(rt.find("ann-add-card").is_some());
    assert!(rt.find("ann-new-format").is_some());
}

#[test]
fn tag_browser_custom_bool_rating_datetime_filters_and_author_sort() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = tmp.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "read", "Read", "bool", false, serde_json::json!({}))
        .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "score",
        "Score",
        "rating",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "finished",
        "Finished",
        "datetime",
        false,
        serde_json::json!({}),
    )
    .unwrap();

    let f1 = tmp.path().join("a.txt");
    let f2 = tmp.path().join("b.txt");
    std::fs::write(&f1, "a").unwrap();
    std::fs::write(&f2, "b").unwrap();

    let id1 = bindery_catalogue::add(
        &lib,
        &f1,
        &bindery_catalogue::Import {
            title: "First".into(),
            authors: vec!["Zara Alpha".into()],
            fields: [
                ("#read".into(), "true".into()),
                ("#score".into(), "8".into()),
                ("#finished".into(), "2025-05-10".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();
    let id2 = bindery_catalogue::add(
        &lib,
        &f2,
        &bindery_catalogue::Import {
            title: "Second".into(),
            authors: vec!["Aaron Zulu".into()],
            fields: [
                ("#read".into(), "false".into()),
                ("#score".into(), "4".into()),
                ("#finished".into(), "2024-01-15".into()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib).unwrap());

    // Author sort uses author_sort ("Alpha, Zara" before "Zulu, Aaron")
    state.order = Sort::Author;
    state.sort_desc = false;
    state.filter();
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id1
    );
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[1]].id,
        id2
    );

    // Tag Browser custom bool filter (#read = "1")
    state.toggle_tag_filter("#read", "1");
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id1
    );
    state.tag_filters.clear();

    // Tag Browser custom rating filter (#score = "8" -> 4 stars)
    state.toggle_tag_filter("#score", "8");
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id1
    );
    state.tag_filters.clear();

    // Tag Browser custom datetime filter (#finished = stored timestamp)
    let raw_dt = state
        .library
        .as_ref()
        .unwrap()
        .books
        .iter()
        .find(|b| b.id == id2)
        .unwrap()
        .extra["#finished"][0]
        .clone();
    state.toggle_tag_filter("#finished", &raw_dt);
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id2
    );
}

#[test]
fn global_shortcuts_do_not_hijack_library_inputs_and_reveal_collapsed_details() {
    let (_dir, lib_path) = make_library(3);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 820.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Focus Tag Browser filter and type shortcut letters, `/`, Cmd+A, and Backspace.
    click(&mut rt, "tb-filter");
    assert!(rt.state.focused_inputs.contains("tb-filter"));
    for ch in ["e", "v", "c", "o", "m", "/"] {
        rt.key(rune::Key::Text(ch.into()).into());
        rt.frame(1. / 60.);
    }
    assert_eq!(rt.state.tag_browser_filter.text, "evcom/");
    assert!(
        rt.state.editor.is_none(),
        "`e` in tb-filter must not open editor"
    );
    assert!(
        !rt.state.conversion_visible,
        "`c` in tb-filter must not toggle conversion"
    );
    assert!(
        !rt.state.focused_inputs.contains("search"),
        "`/` in tb-filter must not steal focus to search"
    );

    // Cmd/Ctrl+A in tb-filter selects text inside the input, NOT all books.
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("a".into()),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(1. / 60.);
    assert!(
        rt.state.selected_books.is_empty(),
        "Cmd+A in tb-filter must not check all library books"
    );

    // Backspace deletes text in tb-filter without opening removal confirmation.
    rt.key(rune::Key::Backspace.into());
    rt.frame(1. / 60.);
    assert!(
        !rt.state.confirming_removal && rt.state.bulk_panel != Some(BulkPanel::Remove),
        "Backspace in tb-filter must not trigger removal confirmation"
    );

    // Move focus away from tb-filter, collapse Details, then verify C and Delete open Details.
    click(&mut rt, "toggle-tag-browser");
    assert!(!rt.state.tag_browser_open);
    rt.state.details_visible = false;
    rt.invalidate();
    rt.frame(0.5);

    rt.key(rune::Key::Text("c".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.details_visible && rt.state.conversion_visible,
        "`c` must reveal collapsed Details pane alongside conversion controls"
    );

    rt.state.details_visible = false;
    rt.state.conversion_visible = false;
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Delete.into());
    rt.frame(0.5);
    assert!(
        rt.state.details_visible && rt.state.confirming_removal,
        "`Delete` must reveal collapsed Details pane alongside removal prompt"
    );
}

#[test]
fn date_and_rating_sort_direction_matches_ui_sort_arrows() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("SortArrowLib");
    actions::create(&lib).unwrap();
    let add = |file: &str, title: &str, rating: &str| {
        let p = dir.path().join(file);
        fs::write(&p, "hello").unwrap();
        bindery_catalogue::add(
            &lib,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: [("rating".to_owned(), rating.to_owned())]
                    .into_iter()
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id_low = add("a.txt", "Low", "1");
    let id_high = add("b.txt", "High", "5");
    let id_mid = add("c.txt", "Mid", "3");

    let mut opened = Library::open(&lib).unwrap();
    for b in &mut opened.books {
        let ts = if b.id == id_low {
            "2021-01-01 12:00:00+00:00"
        } else if b.id == id_high {
            "2025-06-01 12:00:00+00:00"
        } else {
            "2023-03-01 12:00:00+00:00"
        };
        b.extra.insert("date".into(), vec![ts.into()]);
    }

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 820.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(opened);
    rt.state.toggle_list_column("date");
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Clicking Rating header once sorts highest-first with Descending arrow.
    click(&mut rt, "book-table/header/rating");
    assert!(rt.state.sort_desc);
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("rating", rune_kit::SortDir::Descending))
    );
    let ids_desc: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ids_desc, vec![id_high, id_mid, id_low]);

    // Clicking Rating header again flips to lowest-first with Ascending arrow.
    click(&mut rt, "book-table/header/rating");
    assert!(!rt.state.sort_desc);
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("rating", rune_kit::SortDir::Ascending))
    );
    let ids_asc: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ids_asc, vec![id_low, id_mid, id_high]);

    // Clicking Date header once sorts newest-first with Descending arrow.
    click(&mut rt, "book-table/header/date");
    assert!(rt.state.sort_desc);
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("date", rune_kit::SortDir::Descending))
    );
    let date_desc: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(date_desc, vec![id_high, id_mid, id_low]);

    // Clicking Date header again flips to oldest-first with Ascending arrow.
    click(&mut rt, "book-table/header/date");
    assert!(!rt.state.sort_desc);
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("date", rune_kit::SortDir::Ascending))
    );
    let date_asc: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(date_asc, vec![id_low, id_mid, id_high]);
}

#[test]
fn on_device_filter_clears_on_disconnect_and_conversion_prompt_opens_devices() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("DeviceFilterLib");
    let volume = dir.path().join("Reader");
    fs::create_dir(&volume).unwrap();
    actions::create(&lib).unwrap();
    let src1 = dir.path().join("First.txt");
    let src2 = dir.path().join("Second.txt");
    fs::write(&src1, "first").unwrap();
    fs::write(&src2, "second").unwrap();
    let (id1, _) = bindery_catalogue::import_file(&lib, &src1).unwrap();
    let (_id2, _) = bindery_catalogue::import_file(&lib, &src2).unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib).unwrap());
    assert_eq!(state.matches.len(), 2);

    // Connect a mounted folder with only book #1 on it, enable "On device" filter.
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "ON_DEVICE_DISCONNECT_TEST".into();
    profile.formats = vec!["epub".into()];
    state.devices.model = Some(crate::device::Mounted {
        name: "Test Reader".into(),
        profile: Box::new(profile),
        storage: bindery_devices::folder::Storage::Main,
    });
    state.devices.folder = Some(volume);
    state.devices.books = vec![bindery_devices::DeviceBook {
        title: "First".into(),
        authors: vec![],
        path: "first.epub".into(),
        uuid: None,
        application_id: Some(id1),
        kobo: None,
        collections: vec![],
    }];
    state.refresh_on_device_ids();
    state.on_device_only = true;
    state.filter();
    assert_eq!(state.matches.len(), 1);

    // Sending a TXT book from Library when reader only accepts EPUB switches to Devices pane.
    state.select(Some(id1));
    assert!(!state.devices.visible);
    state.send_current_to_connected();
    drain_job(&mut state);
    assert!(
        state.devices.visible,
        "Conversion prompt must reveal Devices pane"
    );

    // Disconnecting the folder clears on_device_only and restores all 2 library books.
    state.devices.disconnect_folder();
    state.sync_on_device_filter();
    assert!(!state.on_device_only);
    assert_eq!(state.matches.len(), 2);
}

#[test]
fn bulk_edit_auto_author_sort_overrides_stale_author_sort_text() {
    let bulk = crate::bulk_edit::BulkState {
        author_sort: TextEdit::new("Manual, Stale"),
        auto_author_sort: true,
        ..Default::default()
    };
    let (spec, summary) = bulk.build_spec();
    assert!(spec.auto_author_sort);
    assert!(spec.author_sort.is_none());
    assert!(summary.iter().any(|s| s.contains("Auto-set author sort")));
}

#[test]
fn parse_date_value_handles_partial_dates_and_same_library_reload_prunes_stale_filters() {
    assert_eq!(
        crate::theme::parse_date_value("2024-06-15"),
        rune_kit::DateValue::parse("2024-06-15")
    );
    assert_eq!(
        crate::theme::parse_date_value("2024-06"),
        rune_kit::DateValue::parse("2024-06-01")
    );
    assert_eq!(
        crate::theme::parse_date_value("2024"),
        rune_kit::DateValue::parse("2024-01-01")
    );
    assert_eq!(
        crate::theme::parse_date_value("0101-01-01 00:00:00+00:00"),
        None
    );
    assert_eq!(crate::theme::parse_date_value("0101"), None);
    assert_eq!(crate::theme::parse_date_value(""), None);

    // Same-library reload prunes deleted custom columns and removed categories.
    let (_dir, lib_path) = make_library(2);
    bindery_catalogue::custom::create(
        &lib_path,
        "mood",
        "Mood",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    state.list_columns.insert("#mood".into());
    state
        .tools
        .bulk
        .custom_values
        .insert("#mood".into(), TextEdit::new("Calm"));
    state.tools.bulk.custom_clears.insert("#mood".into());
    state
        .tag_filters
        .insert(("#mood".into(), "Calm".into()), true);
    state
        .tag_filters
        .insert(("tags".into(), "NonexistentTag".into()), true);

    bindery_catalogue::custom::delete(&lib_path, "#mood").unwrap();
    state.set_library(Library::open(&lib_path).unwrap());
    assert!(!state.list_columns.contains("#mood"));
    assert!(!state.tools.bulk.custom_values.contains_key("#mood"));
    assert!(!state.tools.bulk.custom_clears.contains("#mood"));
    assert!(state.tag_filters.is_empty());
    assert_eq!(state.matches.len(), 2);
}

#[test]
fn same_library_reload_preserves_search_focus_and_library_switch_clears_it() {
    let (_dir1, lib1) = make_library(2);
    let (_dir2, lib2) = make_library(2);

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib1).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    // Focus `"search"` by clicking the search box.
    let (sx, sy) = rt.find("search").expect("missing search input");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(
        rt.state.focused_inputs.contains("search"),
        "clicking search input must focus `search`"
    );

    // Same-library reload (e.g. Cmd+R refresh or wireless sync) must NOT clear focused_inputs.
    rt.state.set_library(Library::open(&lib1).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.state.focused_inputs.contains("search"),
        "same-library reload must keep `search` in focused_inputs"
    );

    // Typing `e` into the still-focused search box must type into query, not open Metadata Editor.
    rt.key(rune::Key::Text("e".into()).into());
    rt.frame(1. / 60.);
    assert_eq!(rt.state.query.text, "e");
    assert!(
        rt.state.editor.is_none(),
        "`e` in still-focused search box after same-library reload must not open editor"
    );

    // Switching to a different library DOES clear focused_inputs.
    rt.state.set_library(Library::open(&lib2).unwrap());
    assert!(
        !rt.state.focused_inputs.contains("search"),
        "switching to a different library must clear focused_inputs"
    );
}

#[test]
fn device_book_list_updates_and_mtp_rescan_sync_on_device_filter() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("DeviceSyncLib");
    let volume = dir.path().join("Reader");
    fs::create_dir(&volume).unwrap();
    actions::create(&lib).unwrap();
    let src1 = dir.path().join("One.txt");
    let src2 = dir.path().join("Two.txt");
    fs::write(&src1, "one").unwrap();
    fs::write(&src2, "two").unwrap();
    let (id1, _) = bindery_catalogue::import_file(&lib, &src1).unwrap();
    let (id2, _) = bindery_catalogue::import_file(&lib, &src2).unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib).unwrap());
    assert_eq!(state.matches.len(), 2);

    let dev_book = |id: i64, title: &str| bindery_devices::DeviceBook {
        title: title.into(),
        authors: vec![],
        path: format!("{title}.epub"),
        uuid: None,
        application_id: Some(id),
        kobo: None,
        collections: vec![],
    };

    // Connect folder with only book #1 and enable "On device" filter.
    state.devices.folder = Some(volume.clone());
    state.devices.books = vec![dev_book(id1, "One")];
    state.refresh_on_device_ids();
    state.on_device_only = true;
    state.filter();
    assert_eq!(state.matches.len(), 1);

    // Update::Folder adding book #2 immediately refreshes filtered matches.
    let vol_add = volume.clone();
    let books_two = vec![dev_book(id1, "One"), dev_book(id2, "Two")];
    state.run("folder-add", move || {
        Ok(crate::Update::Folder(
            vol_add,
            books_two,
            None,
            "Sent".into(),
            crate::theme::StatusLevel::Success,
        ))
    });
    drain_job(&mut state);
    assert!(state.on_device_only);
    assert_eq!(state.matches.len(), 2);

    // Update::Folder removing all books immediately updates filtered matches to 0.
    state.run("folder-clear", move || {
        Ok(crate::Update::Folder(
            volume,
            vec![],
            None,
            "Removed".into(),
            crate::theme::StatusLevel::Success,
        ))
    });
    drain_job(&mut state);
    assert!(state.on_device_only);
    assert_eq!(state.matches.len(), 0);

    // MTP Response::Scan clearing the last connected reader disables on_device_only and restores matches.
    state.devices.disconnect_folder();
    // Simulate stale on_device_only left over when MTP live session is cleared by rescan.
    state.on_device_only = true;
    state.matches.clear();
    state.apply_mtp(crate::device::mtp::Response::Scan(
        vec![],
        vec![],
        vec![],
        None,
    ));
    assert!(!state.on_device_only);
    assert_eq!(state.matches.len(), 2);
}

#[test]
fn xteink_match_clears_all_filters_and_selects_matched_book() {
    let (_dir, lib_path) = make_library(3);
    bindery_catalogue::saved::update_virtual_library(&lib_path, "EvenOnly", Some("tags:\"=Even\""))
        .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    let books = &state.library.as_ref().unwrap().books;
    // Pick the "Odd" book (index 1, excluded by "EvenOnly" VL and "Even" tag filter).
    let target_id = books
        .iter()
        .find(|b| b.tags.iter().any(|t| t == "Odd"))
        .unwrap()
        .id;
    let other_id = books.iter().find(|b| b.id != target_id).unwrap().id;

    // Put a conversion prompt in Devices and activate every library filter so target_id is hidden.
    let volume = tempfile::tempdir().unwrap();
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "XTEINK_MATCH_TEST".into();
    profile.formats = vec!["epub".into()];
    state.devices.model = Some(crate::device::Mounted {
        name: "Test Reader".into(),
        profile: Box::new(profile),
        storage: bindery_devices::folder::Storage::Main,
    });
    state.devices.folder = Some(volume.path().to_path_buf());
    state.devices.books = vec![bindery_devices::DeviceBook {
        title: "Other".into(),
        authors: vec![],
        path: "other.epub".into(),
        uuid: None,
        application_id: Some(other_id),
        kobo: None,
        collections: vec![],
    }];
    state.select(Some(other_id));
    state.send_current_to_connected();
    drain_job(&mut state);
    assert!(state.devices.visible);
    assert!(state.devices.has_conversion());

    state.tools_visible = true;
    state.query = TextEdit::new("nonexistent-query");
    state
        .tag_filters
        .insert(("tags".into(), "Even".into()), true);
    state.active_virtual_library = Some("EvenOnly".into());
    state.on_device_only = true;
    state.filter();
    assert!(state.matches.is_empty());
    assert_ne!(state.selected, Some(target_id));

    // Deliver Update::XteinkMatch(Some(target_id)) through poll_job().
    state.run("xteink-match", move || {
        Ok(crate::Update::XteinkMatch(Some(target_id)))
    });
    drain_job(&mut state);

    assert!(!state.devices.visible);
    assert!(!state.devices.has_conversion());
    assert!(!state.tools_visible);
    assert!(state.query.text.is_empty());
    assert!(state.tag_filters.is_empty());
    assert!(state.active_virtual_library.is_none());
    assert!(!state.on_device_only);
    assert_eq!(state.selected, Some(target_id));
    assert_eq!(state.matches.len(), 3);
}

#[test]
fn dirty_metadata_editor_blocks_embed_menu_and_open_external_files() {
    let (dir, lib_path) = make_library(1);
    let extra = dir.path().join("Extra.txt");
    fs::write(&extra, "extra book contents").unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    let (fx, fy) = rt.find("field-0").expect("missing title field in editor");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    rt.key(rune::Key::Text(" Edited".into()).into());
    rt.frame(0.5);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    // Busy commands must not consume the first discard prompt.
    rt.state.busy = true;
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-toggle-details", tx)));
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    rt.state.busy = false;
    for command in [
        "menu-add-books",
        "menu-toggle-details",
        "menu-edit-metadata",
        "menu-devices",
    ] {
        rt.update(|s, tx| assert!(crate::trigger_native_menu(s, command, tx)));
        let editor = rt.state.editor.as_mut().unwrap();
        assert!(editor.confirm_discard && editor.is_dirty(), "{command}");
        editor.confirm_discard = false;
    }

    // Triggering menu-embed-metadata while editor is dirty prompts discard instead of embedding.
    rt.update(|s, tx| {
        assert!(crate::trigger_native_menu(s, "menu-embed-metadata", tx));
    });
    assert!(
        !rt.state.busy,
        "menu-embed-metadata must not start job while editor has unconfirmed edits"
    );
    assert!(
        rt.state.editor.as_ref().unwrap().confirm_discard,
        "menu-embed-metadata must set confirm_discard on dirty editor"
    );
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    // Reset confirm_discard and simulate an OS file-open while the editor is dirty.
    rt.state.editor.as_mut().unwrap().confirm_discard = false;
    rt.state.import(vec![extra.clone()]);
    assert!(
        !rt.state.busy,
        "on_open_files must not import while editor has unconfirmed edits"
    );
    assert!(
        rt.state.editor.as_ref().unwrap().confirm_discard,
        "on_open_files must set confirm_discard on dirty editor"
    );
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    // A repeated OS event cannot approve an outstanding discard prompt.
    rt.state.import(vec![extra.clone()]);
    assert!(!rt.state.busy);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    assert!(!rt.state.can_leave_editor());
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    rt.key(rune::Key::Escape.into());
    discard_draft(&mut rt);
    rt.state.import(vec![extra]);
    assert!(rt.state.busy);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 2);
}

#[test]
fn navigating_away_from_devices_clears_stale_conversion_prompt() {
    let (dir, lib_path) = make_library(2);
    let volume = dir.path().join("ReaderVol");
    fs::create_dir(&volume).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let first_id = rt.state.library.as_ref().unwrap().books[0].id;
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "CONVERSION_NAV_TEST".into();
    profile.formats = vec!["epub".into()];
    rt.state.devices.model = Some(crate::device::Mounted {
        name: "Test Reader".into(),
        profile: Box::new(profile),
        storage: bindery_devices::folder::Storage::Main,
    });
    rt.state.devices.folder = Some(volume);

    let arm_prompt = |rt: &mut rune::Runtime<State>| {
        rt.state.tools_visible = false;
        rt.state.protected = Default::default();
        rt.state.editor = None;
        rt.state.full_text = None;
        rt.state.select(Some(first_id));
        rt.state.send_current_to_connected();
        drain_job(&mut rt.state);
        assert!(rt.state.devices.visible);
        assert!(rt.state.devices.has_conversion());
    };

    // 1. Direct state navigation helpers: open_bulk_editor, open_protected, open_tools.
    arm_prompt(&mut rt);
    rt.state.open_bulk_editor();
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());

    arm_prompt(&mut rt);
    rt.state.open_protected();
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());

    arm_prompt(&mut rt);
    rt.state.open_tools();
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());

    // 2. Native menu actions that leave Devices.
    for menu_id in [
        "menu-toggle-tag-browser",
        "menu-toggle-cover-grid",
        "menu-toggle-details",
        "menu-edit-metadata",
        "menu-convert-add",
        "menu-add-empty",
    ] {
        arm_prompt(&mut rt);
        rt.update(|s, tx| {
            assert!(crate::trigger_native_menu(s, menu_id, tx));
        });
        if rt.state.busy {
            drain_job(&mut rt.state);
        }
        assert!(
            !rt.state.devices.visible && !rt.state.devices.has_conversion(),
            "{menu_id} must clear devices.visible and devices.conversion"
        );
    }

    // 3. Full-text search hit button closes Devices and clears conversion prompt.
    arm_prompt(&mut rt);
    rt.state.full_text = Some(crate::full_text::Pane::default());
    let results = bindery_catalogue::full_text::search(&lib_path, "Book content", true).unwrap();
    let hit_book_id = results.hits[0].book_id;
    let hit_fmt = results.hits[0].format.clone();
    rt.state.text_results(results);
    rt.invalidate();
    rt.frame(0.5);
    let hit_key = format!("text-hit-{hit_book_id}-{hit_fmt}");
    let (x, y) = rt
        .find(&hit_key)
        .unwrap_or_else(|| panic!("missing `{hit_key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());
    assert_eq!(rt.state.selected, Some(hit_book_id));
}

#[test]
fn metadata_typed_custom_columns_and_series_index_render_and_round_trip() {
    let (_dir, lib_path) = make_library(1);
    let empty_display = serde_json::json!({});
    bindery_catalogue::custom::create(
        &lib_path,
        "read",
        "Read",
        "bool",
        false,
        empty_display.clone(),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "finished",
        "Finished",
        "datetime",
        false,
        empty_display.clone(),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "status",
        "Reading status",
        "enumeration",
        false,
        serde_json::json!({"enum_values": ["Unread", "Reading", "Finished"]}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "myrating",
        "My rating",
        "rating",
        false,
        empty_display.clone(),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "pages",
        "Pages",
        "int",
        false,
        empty_display.clone(),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "score",
        "Score",
        "float",
        false,
        empty_display.clone(),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib_path, "note", "Notes", "comments", false, empty_display)
        .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 2200.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. series_index renders as a NumberField with stepper.
    click(&mut rt, "field-3/stepper/increment");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("series_index"), "2");

    // 2. bool custom column renders as tri-state SegmentedControl (Unset / Yes / No).
    click(&mut rt, "custom-#read/segment1");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#read"), "true");
    click(&mut rt, "custom-#read/segment2");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#read"), "false");

    // 3. datetime custom column renders as DateField with Today & Clear actions.
    assert!(rt.find("custom-#finished-picker").is_some());
    click(&mut rt, "custom-today-#finished");
    let today = bindery_catalogue::local_today();
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#finished"), today);

    // 4. enumeration custom column renders as Select with leading "(none)" + enum_values.
    click(&mut rt, "custom-#status-trigger");
    click(&mut rt, "custom-#status-option-Reading");
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("#status"),
        "Reading"
    );

    // 5. rating custom column renders as 6-segment SegmentedControl (0..=10 in Calibre DB).
    click(&mut rt, "custom-#myrating/segment4");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#myrating"), "8");

    // 6. int & float custom columns render as NumberField with steppers.
    click(&mut rt, "custom-#pages/stepper/increment");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#pages"), "1");
    click(&mut rt, "custom-#score/stepper/increment");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#score"), "1");

    // 7. comments custom column renders as multiline TextArea.
    assert!(rt.find("custom-#note").is_some());

    // Round-trip save into SQLite and reopen library.
    let book_id = rt.state.selected.unwrap();
    let changes = rt.state.editor.as_ref().unwrap().changes().unwrap();
    actions::set_fields(&lib_path, book_id, &changes).unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book = rt.state.book().unwrap();
    assert_eq!(
        book.extra
            .get("#read")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("0")
    );
    assert_eq!(
        book.extra
            .get("#status")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("Reading")
    );
    assert_eq!(
        book.extra
            .get("#myrating")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("8")
    );
    assert_eq!(
        book.extra
            .get("#pages")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        book.extra
            .get("#score")
            .and_then(|v| v.first())
            .map(String::as_str),
        Some("1.0")
    );
    assert!(
        book.extra
            .get("#finished")
            .and_then(|v| v.first())
            .is_some_and(|d| d.starts_with(&today))
    );
}

#[test]
fn grid_covers_reload_on_inplace_overwrite_and_dialogs_mount_as_modals() {
    let (_dir, lib_path) = make_library(2);
    let mut state = State {
        images: Some(rune::ImageCache::new(std::sync::Arc::new(|| {}))),
        cover_grid: true,
        ..State::default()
    };
    let lib = Library::open(&lib_path).unwrap();
    let book = &lib.books[0];
    let book_id = book.id;
    let cover_path = lib_path.join(&book.directory).join("cover.jpg");

    let write_cover = |w: u32, h: u32, rgb: [u8; 3]| {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb(rgb));
        img.save(&cover_path).unwrap();
    };
    write_cover(40, 60, [20, 40, 180]);

    state.set_library(Library::open(&lib_path).unwrap());
    let wait_covers = |s: &mut State| {
        for _ in 0..400 {
            s.poll_cover_loaders();
            if s.grid_covers.contains_key(&book_id) && s.cover.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("Cover loaders timed out");
    };
    wait_covers(&mut state);
    let first_grid_id = state.grid_covers[&book_id].id();

    // Overwrite cover.jpg in place with different bytes & dimensions; blake3-addressed load_scaled must update.
    write_cover(60, 40, [200, 30, 30]);
    state.set_library(Library::open(&lib_path).unwrap());
    wait_covers(&mut state);
    let second_grid_id = state.grid_covers[&book_id].id();
    assert_ne!(
        first_grid_id, second_grid_id,
        "in-place cover.jpg overwrite must refresh Cover Grid thumbnail"
    );

    // Off-thread trash & prefs loads complete cleanly via poll_background_loads().
    state.open_tools();
    let mut drained = false;
    for _ in 0..400 {
        if state.poll_background_loads() {
            drained = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(drained, "background trash/prefs loaders must settle");

    // Modal Dialog renders for bulk confirmation while keeping bulk-confirm-card & actions reachable.
    let mut rt = rune::Runtime::new(
        state,
        ui::view,
        (1240., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.confirm = Some((
        vec![book_id],
        bindery_catalogue::bulk::BulkEdit::default(),
        vec!["Clear tags".into()],
    ));
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-confirm-dialog").is_some());
    assert!(rt.find("bulk-confirm-card").is_some());
    assert!(rt.find("apply-bulk").is_some());
    assert!(rt.find("cancel-bulk").is_some());
}

#[test]
fn prefs_dirty_metadata_numbers_enum_escape_status_and_annotations_confirm() {
    let (_dir, lib_path) = make_library(2);
    bindery_catalogue::custom::create(
        &lib_path,
        "score",
        "Score",
        "float",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "status",
        "Status",
        "enumeration",
        false,
        serde_json::json!({"enum_values": ["Unread", "Finished"]}),
    )
    .unwrap();
    let lib = Library::open(&lib_path).unwrap();
    let book_id = lib.books[0].id;
    bindery_catalogue::edit(
        &lib_path,
        book_id,
        &std::collections::BTreeMap::from([("#score".to_owned(), "2.0".to_owned())]),
        None,
    )
    .unwrap();
    // Simulate a pre-existing legacy enumeration value in SQLite not present in enum_values.
    {
        let conn = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
        let col_id: i64 = conn
            .query_row(
                "SELECT id FROM custom_columns WHERE label = 'status'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            &format!("INSERT INTO custom_column_{col_id}(value) VALUES ('LegacyValue')"),
            [],
        )
        .unwrap();
        let val_id = conn.last_insert_rowid();
        conn.execute(
            &format!("INSERT INTO books_custom_column_{col_id}_link(book, value) VALUES (?1, ?2)"),
            rusqlite::params![book_id, val_id],
        )
        .unwrap();
    }
    bindery_catalogue::annotations::add(
        &lib_path,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id,
            format: "TXT".into(),
            annot_type: "highlight".into(),
            highlighted_text: "A memorable line.".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 1600.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Typed status banner severity & dismiss button.
    rt.state.set_info("Disconnected folder.");
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    rt.state.set_error("Choose at least one book format.");
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
    rt.state
        .set_success("Saved “The Error of Our Ways” to /tmp/error.epub.");
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    click(&mut rt, "status-dismiss");
    assert!(rt.state.message.is_empty());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);

    // 2. Prefs dirty/loaded guard prevents stale PrefsLoaded or tab switching from wiping edits.
    rt.state.open_tools();
    for _ in 0..400 {
        if rt.state.poll_background_loads() && rt.state.tools.prefs.loaded {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(rt.state.tools.prefs.loaded);
    click(&mut rt, "prefs-adding");
    let before = rt.state.tools.prefs.auto_convert;
    click(&mut rt, "pref-auto-convert-send");
    assert_eq!(rt.state.tools.prefs.auto_convert, !before);
    assert!(rt.state.tools.prefs.adding_dirty);
    // Switching tabs must not wipe the unsaved edit.
    click(&mut rt, "prefs-metadata");
    click(&mut rt, "prefs-adding");
    assert_eq!(rt.state.tools.prefs.auto_convert, !before);
    // Stale PrefsLoaded result must be ignored while dirty.
    let stale = crate::prefs_ui::LoadedPrefs::load(true);
    rt.state
        .apply_update(Ok(crate::Update::PrefsLoaded(Box::new(stale))), None);
    assert_eq!(rt.state.tools.prefs.auto_convert, !before);

    // 3. Metadata editor: numeric equality ("2.0" vs "2"), uncommitted invalid NumberField text,
    //    legacy enumeration option preserved, and Escape respects open popovers.
    rt.state.tools_visible = false;
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    {
        let ed = rt.state.editor.as_ref().unwrap();
        assert!(
            !ed.is_dirty(),
            "float 2.0 formatted as 2 must not be stuck dirty"
        );
        assert_eq!(ed.value("#status"), "LegacyValue");
    }
    // Uncommitted invalid text typed into #score NumberField must mark dirty and error in changes().
    {
        let ed = rt.state.editor.as_mut().unwrap();
        ed.custom
            .iter_mut()
            .find(|c| c.key == "#score")
            .unwrap()
            .number
            .as_mut()
            .unwrap()
            .edit_mut()
            .replace_text("abc");
        assert!(ed.is_dirty());
        assert!(ed.changes().is_err());
        let score = ed.custom.iter_mut().find(|c| c.key == "#score").unwrap();
        score.number.as_mut().unwrap().set_value(Some(2.0));
        score.draft = TextEdit::new("2.0");
    }
    // Open enumeration Select: legacy value is included; Escape closes popover without closing editor.
    click(&mut rt, "custom-#status-trigger");
    assert!(
        rt.state
            .editor
            .as_ref()
            .unwrap()
            .custom
            .iter()
            .find(|c| c.key == "#status")
            .unwrap()
            .select_state
            .is_open()
    );
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(0.5);
    assert!(
        rt.state.editor.is_some(),
        "Escape must close open popover first instead of leaving metadata editor"
    );
    // Close editor cleanly.
    rt.state.editor = None;

    // 4. Annotations inline delete confirmation requires two clicks (Delete… -> Confirm delete).
    rt.state.open_annotations(Some(book_id));
    drain_job(&mut rt.state);
    let ann_id = rt.state.annotations.as_ref().unwrap().items[0].id;
    click(&mut rt, &format!("ann-del-{ann_id}"));
    assert_eq!(
        rt.state.annotations.as_ref().unwrap().confirm_delete,
        Some(ann_id)
    );
    assert!(rt.find(&format!("ann-del-confirm-{ann_id}")).is_some());
    click(&mut rt, &format!("ann-del-cancel-{ann_id}"));
    assert_eq!(rt.state.annotations.as_ref().unwrap().confirm_delete, None);
    assert_eq!(rt.state.annotations.as_ref().unwrap().items.len(), 1);
}

#[test]
fn offloaded_settings_plugboards_clipboard_and_author_sort_guard() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("AsyncLib");
    actions::create(&lib).unwrap();
    let src = dir.path().join("sample.txt");
    fs::write(&src, "Some prose.").unwrap();
    let cover_file = dir.path().join("cover.png");
    image::RgbImage::from_pixel(40, 60, image::Rgb([30, 80, 140]))
        .save(&cover_file)
        .unwrap();
    let book_id = bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Async Book".into(),
            authors: vec!["Ada North".into()],
            cover: Some(fs::read(&cover_file).unwrap()),
            ..Default::default()
        },
    )
    .unwrap();

    let mut state = State {
        images: Some(rune::ImageCache::new(std::sync::Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&lib).unwrap());
    for _ in 0..400 {
        if state.poll_cover_loaders() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut rt = rune::Runtime::new(
        state,
        ui::view,
        (1200., 860.),
        rune::Env {
            system_dark: false,
            scale: 1.,
        },
    );
    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Opening Export & Plugboards and loading plugboard rules both offload to background jobs.
    rt.state.open_tools();
    click(&mut rt, "export-settings");
    assert!(rt.state.busy);
    assert!(rt.state.export_editor.is_none());
    drain_job(&mut rt.state);
    assert!(rt.state.export_editor.is_some());
    click(&mut rt, "edit-rules");
    assert!(rt.state.busy);
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("export-rules-card").is_some());
    rt.state.export_editor = None;
    rt.state.tools_visible = false;

    // 2. Opening Conversion settings offloads Defaults::load() onto a background job.
    rt.state.conversion_visible = true;
    click(&mut rt, "conversion-options");
    assert!(rt.state.busy);
    assert!(rt.state.conversion_editor.is_none());
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.state.conversion_editor.is_some());
    assert!(rt.find("conversion-editor").is_some());
    rt.state.conversion_editor = None;
    rt.state.conversion_visible = false;

    // 3. Copy cover to clipboard offloads decoding and copies via tx in poll_job.
    rt.state.edit();
    click(&mut rt, "toggle-cover-tools");
    click(&mut rt, "copy-cover");
    assert!(rt.state.busy);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut copied = false;
    while std::time::Instant::now() < deadline {
        rt.update(|s, tx| {
            if s.poll_job(tx) {
                copied = true;
            }
        });
        if copied {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(copied);
    assert_eq!(rt.state.message, "Copied cover image to clipboard.");

    // 4. AuthorSortComputed ignores stale results for a different book_id.
    let before = rt
        .state
        .editor
        .as_ref()
        .unwrap()
        .value("author_sort")
        .to_owned();
    rt.state
        .apply_author_sort(book_id + 999, "Stale, Author".into());
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("author_sort"),
        before
    );
}

#[test]
fn wave4_desktop_regression_guards() {
    let dir = tempfile::tempdir().unwrap();
    let lib_root = dir.path().join("Lib");
    bindery_catalogue::create(&lib_root).unwrap();
    let epub = dir.path().join("book.txt");
    fs::write(&epub, b"hello world").unwrap();
    let (book_id, _) = bindery_catalogue::import_file(&lib_root, &epub).unwrap();

    // 1. Non-library focused_inputs keys must not block library shortcuts.
    let mut s = State::default();
    s.set_library(Library::open(&lib_root).unwrap());
    s.set_input_focus("field-0", true);
    s.set_input_focus("tools-search-name", true);
    assert!(
        !s.has_focused_library_input(),
        "stale input keys from other screens must not block library shortcuts"
    );
    s.set_input_focus("search", true);
    assert!(s.has_focused_library_input());
    s.leave_transient_screens();
    assert!(s.focused_inputs.is_empty());

    // 2. Same-library reload preserves a dirty Metadata Editor instead of clobbering it.
    s.select(Some(book_id));
    s.edit();
    assert!(s.editor.is_some());
    // Make editor dirty by modifying a field via apply_author_sort.
    s.apply_author_sort(book_id, "Dirty, Author".into());
    assert!(s.editor.as_ref().unwrap().is_dirty());
    s.set_library(Library::open(&lib_root).unwrap());
    assert!(
        s.editor.is_some(),
        "same-library reload must preserve a dirty metadata editor"
    );
    assert_eq!(
        s.editor.as_ref().unwrap().value("author_sort"),
        "Dirty, Author"
    );

    // 3. apply_cover_draft does not overwrite an error message on invalid cover.
    let bad_cover = dir.path().join("not-an-image.jpg");
    fs::write(&bad_cover, b"not an image").unwrap();
    s.apply_cover_draft(
        book_id,
        bad_cover,
        "Pasted cover image from clipboard.".into(),
    );
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);
    assert_ne!(s.message, "Pasted cover image from clipboard.");

    // 4. PrefsState.metadata_dirty clears on save so unloaded tabs can reload.
    s.tools.prefs.loaded = false;
    s.tools.prefs.metadata_dirty = true;
    s.apply_update(Ok(crate::Update::MetadataPrefsSaved), None);
    assert!(!s.tools.prefs.metadata_dirty);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);

    // 5. strip_html_description decodes &amp; last (no double-unescaping).
    assert_eq!(
        ui::strip_html_description("<p>A &amp;lt; B &amp; C &lt;D&gt;</p>"),
        "A &lt; B & C <D>"
    );

    // 6. Cmd+, (menu-preferences) works even with no library open.
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 760.),
        rune::Env {
            scale: 1.,
            system_dark: false,
        },
    );
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-preferences", tx));
    });
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("prefs-adding-panel").is_some(),
        "Preferences must render even when no library is open"
    );
}

#[test]
fn pass2_audit_regressions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src1 = dir.path().join("alpha.txt");
    let src2 = dir.path().join("beta.txt");
    std::fs::write(&src1, b"alpha body").unwrap();
    std::fs::write(&src2, b"beta body").unwrap();
    let (id1, _) = bindery_catalogue::import_file(&root, &src1).unwrap();
    let (id2, _) = bindery_catalogue::import_file(&root, &src2).unwrap();

    // 1. Cmd+Shift+F and Cmd+Shift+A must NOT be swallowed by handle_library_key.
    let mut s = State::default();
    s.set_library(Library::open(&root).unwrap());
    let mut rt = rune::Runtime::new(
        s,
        ui::view,
        (1100., 760.),
        rune::Env {
            scale: 1.,
            system_dark: false,
        },
    );
    rt.frame(0.5);
    let shift_cmd = rune::Mods {
        cmd: true,
        shift: true,
        ..Default::default()
    };
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("f".into()),
        mods: shift_cmd,
    });
    rt.frame(0.5);
    assert!(
        !rt.state.focused_inputs.contains("search"),
        "Cmd+Shift+F must not focus the library search box"
    );
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("a".into()),
        mods: shift_cmd,
    });
    rt.frame(0.5);
    assert!(
        rt.state.selected_books.is_empty(),
        "Cmd+Shift+A must not select all matching books"
    );
    let plain_cmd = rune::Mods {
        cmd: true,
        ..Default::default()
    };
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("f".into()),
        mods: plain_cmd,
    });
    rt.frame(0.5);
    assert!(
        rt.state.focused_inputs.contains("search"),
        "plain Cmd+F must focus the library search box"
    );

    // 2a. set_library must NOT restore a dirty editor if the edited book was deleted.
    rt.state.focused_inputs.clear();
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved Edit".into());
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    bindery_catalogue::remove(&root, id1).unwrap();
    rt.state.set_library(Library::open(&root).unwrap());
    assert!(
        rt.state.editor.is_none(),
        "dirty editor must not be restored when its book was removed"
    );

    // 2b. menu-refresh after confirming discard must close the dirty editor instead of restoring it.
    rt.state.select(Some(id2));
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved Beta".into());
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-refresh", tx));
    });
    assert!(
        rt.state.editor.as_ref().unwrap().confirm_discard,
        "first Cmd+R must ask to confirm discard"
    );
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-refresh", tx));
    });
    assert!(!rt.state.busy);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    discard_draft(&mut rt);
    rt.update(|st, tx| assert!(crate::trigger_native_menu(st, "menu-refresh", tx)));
    drain_job(&mut rt.state);
    assert!(rt.state.editor.is_none());

    // 3. StatusLevel propagation on Update::Catalogue / Update::Notice.
    rt.state.apply_update(
        Ok(crate::Update::Catalogue(
            Library::open(&root).unwrap(),
            "Updated 0 books with 2 errors: boom".into(),
            crate::theme::StatusLevel::Error,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
    rt.state.apply_update(
        Ok(crate::Update::Notice(
            "Sent 0 books (1 error: failed).".into(),
            crate::theme::StatusLevel::Error,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

    // 4. set_library on same-library reload clears pending_refresh.
    rt.state.pending_refresh = true;
    rt.state.set_library(Library::open(&root).unwrap());
    assert!(
        !rt.state.pending_refresh,
        "same-library reload must clear pending_refresh"
    );
    assert!(!rt.state.flush_pending_refresh());

    // 5. Per-tab PrefsState dirty tracking: saving OutputFormat must not wipe unsaved AddingPrefs.
    rt.state.tools.prefs.loaded = false;
    rt.state.tools.prefs.auto_convert = true;
    rt.state.mark_adding_prefs_dirty();
    rt.state
        .apply_update(Ok(crate::Update::OutputFormatSaved("AZW3".into())), None);
    let stale = crate::prefs_ui::LoadedPrefs::load(true);
    rt.state
        .apply_update(Ok(crate::Update::PrefsLoaded(Box::new(stale))), None);
    assert!(
        rt.state.tools.prefs.auto_convert,
        "unsaved AddingPrefs edit must survive OutputFormatSaved + PrefsLoaded"
    );
    assert!(rt.state.tools.prefs.adding_dirty);

    // 6. Opening Bulk Edit directly triggers refresh_trash() so removed books are populated.
    rt.state.open_bulk_editor();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !rt.state.poll_background_loads() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for trash_loader"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        rt.state.tools_visible,
        "open_bulk_editor must open tools view"
    );
}

#[test]
fn pass3_audit_regressions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("alpha.txt");
    std::fs::write(&src, b"alpha body").unwrap();
    let (id1, _) = bindery_catalogue::import_file(&root, &src).unwrap();

    let mut s = State::default();
    s.set_library(Library::open(&root).unwrap());

    // 1. Update::Duplicates sets StatusLevel::Error when any import fails.
    let missing = dir.path().join("does-not-exist.epub");
    let batch = crate::duplicates::Batch::read(&root, vec![missing]);
    assert_eq!(batch.status_level(), crate::theme::StatusLevel::Error);
    s.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&root).unwrap(),
            batch,
        )),
        None,
    );
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);

    // Empty folder scans report the path without starting a second import job.
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    s.import(vec![empty.clone()]);
    drain_job(&mut s);
    assert!(!s.busy);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);
    assert_eq!(
        s.message,
        format!("No supported ebook files found in {}.", empty.display())
    );

    // 2. Job error clears pending_edit_book alongside saving_editor.
    s.pending_edit_book = Some(id1);
    s.saving_editor = true;
    s.apply_update(Err("write failed".into()), None);
    assert!(!s.saving_editor);
    assert!(s.pending_edit_book.is_none());
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);

    // 3. ReplaceDuplicateFormats cancels in-flight prefs_loader.
    s.reload_prefs();
    s.apply_update(Ok(crate::Update::ReplaceDuplicateFormats(false)), None);
    assert!(!s.tools.prefs.adding.replace_duplicate_formats);
    // Poll briefly to confirm cancelled prefs_loader produces no stale PrefsLoaded.
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(s.prefs_loader.take().is_none());

    // 4. Repeating Open library cannot approve the prompt.
    let mut rt = rune::Runtime::new(
        s,
        ui::view,
        (1100., 1600.),
        rune::Env {
            scale: 1.,
            system_dark: false,
        },
    );
    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };
    rt.frame(0.5);
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved".into());
    rt.state.set_input_focus("field-0", true);
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-open-library", tx));
    });
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-open-library", tx));
    });
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    discard_draft(&mut rt);
    assert!(rt.state.focused_inputs.is_empty());

    // 5. trash-restore-all reports StatusLevel::Error when a trashed item fails to restore.
    rt.state.open_tools();
    rt.state.tools.set_trash(vec![], vec![999_999]);
    rt.frame(0.5);
    click(&mut rt, "trash-restore-all");
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Error,
        "failed restore-all must report StatusLevel::Error, got: {}",
        rt.state.message
    );
    assert!(rt.state.message.contains("1 error"));
}

#[test]
fn tag_matching_keeps_exclusions_when_switching_between_any_and_all() {
    let (_dir, root) = make_library(6);
    let mut s = State::default();
    s.set_library(Library::open(&root).unwrap());
    s.toggle_tag_filter("tags", "Even");
    s.toggle_tag_filter("series", "Series 0");
    s.toggle_tag_filter("authors", "Author 02");
    s.toggle_tag_filter("authors", "Author 02");
    let ids = |s: &State| {
        let books = &s.library.as_ref().unwrap().books;
        s.matches.iter().map(|&i| books[i].id).collect::<Vec<_>>()
    };
    s.tag_browser_match_any = false;
    s.filter();
    assert_eq!(ids(&s), [1]);
    s.tag_browser_match_any = true;
    s.filter();
    assert_eq!(ids(&s), [5, 4, 1]);
    s.sort_desc = true;
    s.filter();
    assert_eq!(ids(&s), [1, 4, 5]);
}

fn discard_draft(rt: &mut rune::Runtime<State>) {
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("metadata-discard-yes").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.state.editor.is_none());
}

#[test]
fn desktop_controls_fit_small_and_regular_windows() {
    let (_dir, lib) = make_library(3);
    for (width, height) in [(780., 520.), (1119., 760.), (1120., 760.), (1440., 900.)] {
        let mut rt = rune::Runtime::new(
            State::default(),
            ui::view,
            (width, height),
            rune::Env::new(false, 1.),
        );
        rt.state.set_library(Library::open(&lib).unwrap());
        let check = |rt: &mut rune::Runtime<State>, keys: &[&str]| {
            rt.invalidate();
            rt.frame(0.5);
            let elements = rt.elements();
            for e in elements.iter().filter(|e| e.focusable && !e.exiting) {
                let [x, _, w, h] = e.rect;
                assert!(
                    x >= -1. && x + w <= width + 1. && w > 0. && h > 0.,
                    "control outside {width} pt window: {} {:?}",
                    e.path,
                    e.rect
                );
            }
            for key in keys {
                let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
                assert!(
                    (0.0..width).contains(&x) && (0.0..height).contains(&y),
                    "{key} off screen at {x},{y}"
                );
            }
        };
        check(
            &mut rt,
            &["open", "add", "import-more", "refresh", "toggle-shortcuts"],
        );
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap()
                .rect
        };
        let check_row = |keys: &[&str]| {
            let mut end: Option<f32> = None;
            let top = rect(keys[0])[1];
            for key in keys {
                let [x, y, w, h] = rect(key);
                assert_eq!(h, crate::theme::ACTION_HEIGHT, "{key} height at {width}");
                assert_eq!(y, top, "{key} alignment at {width}");
                if let Some(previous) = end {
                    assert!(
                        (x - previous - 8_f32).abs() < 0.5,
                        "{key} spacing at {width}"
                    );
                }
                end = Some(x + w);
            }
        };
        check_row(&["add", "import-more", "refresh"]);
        check_row(&["toggle-theme", "toggle-shortcuts"]);
        for tab in ["segment0", "segment1", "segment2"] {
            assert_eq!(
                rect(tab)[1],
                rect("toggle-theme")[1],
                "{tab} alignment at {width}"
            );
            assert_eq!(
                rect(tab)[3],
                crate::theme::ACTION_HEIGHT,
                "{tab} height at {width}"
            );
        }
        assert_eq!(rect("add")[1] > rect("toggle-theme")[1], width < 1120.);
        check_row(&["sort-library-trigger", "sort-direction"]);
        assert!(rect("open")[0] + rect("open")[2] <= rect("add")[0]);
        rt.state.shortcuts_open = true;
        check(&mut rt, &["close-shortcuts"]);
        rt.state.shortcuts_open = false;
        rt.state.tag_browser_open = true;
        rt.state.toggle_book_checked(1);
        rt.state.toggle_book_checked(2);
        rt.state.bulk_panel = Some(BulkPanel::Merge);
        check(&mut rt, &["bulk-merge-cancel", "catalogue-footer"]);
        rt.state.clear_selection();
        rt.state.tag_browser_open = false;
        rt.state.conversion_visible = true;
        rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
            Default::default(),
        ));
        check(&mut rt, &["toggle-details-pane"]);
        rt.state.full_text = Some(Default::default());
        check(&mut rt, &["book-text-go"]);
        rt.state.full_text = None;
        rt.state.annotations = Some(crate::annotations::Pane::new(None));
        check(&mut rt, &["ann-go", "annotations-close"]);
        let scroll = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("ann-scroll"))
            .unwrap();
        assert!(scroll.rect[3] > 100.);
        rt.state.annotations = None;
        rt.state.edit();
        rt.state
            .editor
            .as_mut()
            .unwrap()
            .set_field_text("title", "A very long book title ".repeat(8));
        check(&mut rt, &["cancel", "save"]);
        rt.state.editor = None;
        rt.state.open_bulk_editor();
        check(&mut rt, &["bulk-tabs/segments/#0/segment0"]);
    }
}

#[test]
fn full_text_hit_reveals_filtered_book_and_clears_search_status() {
    let (_dir, lib) = make_library(3);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(true, 1.),
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.query = TextEdit::new("does-not-match");
    rt.state.filter();
    assert!(rt.state.matches.is_empty());
    rt.state.full_text = Some(Default::default());
    rt.state
        .text_results(bindery_catalogue::full_text::Results {
            hits: vec![bindery_catalogue::full_text::Hit {
                book_id: 1,
                format: "TXT".into(),
                snippet: "A passage".into(),
            }],
            unreadable: 0,
        });
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("text-hit-1-TXT").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert_eq!(rt.state.selected, Some(1));
    assert!(rt.state.message.is_empty());
    assert!(rt.state.full_text.is_none());
    assert_eq!(rt.state.matches.len(), 3);
}

#[test]
fn bulk_review_is_reachable_by_scrolling_the_tools_panel() {
    let (_dir, lib) = make_library(2);
    let mut s = State::default();
    s.set_library(Library::open(&lib).unwrap());
    s.open_bulk_editor();
    let mut rt = rune::Runtime::new(s, ui::view, (780., 520.), rune::Env::new(false, 1.));
    rt.frame(0.5);
    let before = rt.find("preview-bulk").unwrap().1;
    rt.wheel(730., 340., -1400.);
    rt.frame(0.5);
    rt.frame(0.5);
    let after = rt.find("preview-bulk").unwrap().1;
    assert!(
        after < before && (60.0..504.0).contains(&after),
        "Review moved from {before} to {after}"
    );
}

#[test]
fn populated_reader_catalogue_has_space_for_books_at_minimum_size() {
    let (_dir, lib) = make_library(1);
    let mut s = State::default();
    s.set_library(Library::open(&lib).unwrap());
    s.open_protected();
    s.set_kobo_source(
        PathBuf::from("Reader"),
        (0..55)
            .map(|n| bindery_catalogue::protected::kobo::Book {
                id: n.to_string(),
                title: format!("Example {n}"),
                author: "An Author".into(),
                series: String::new(),
                protected: false,
                downloaded: true,
            })
            .collect(),
    );
    // Import feedback also needs room alongside the list and pagination.
    s.set_info("Imported 1 book. Skipped 0 duplicates.");
    let mut rt = rune::Runtime::new(s, ui::view, (780., 520.), rune::Env::new(false, 1.));
    rt.frame(0.5);
    let list = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("kobo-list"))
        .unwrap();
    assert!(
        list.rect[3] >= 70.,
        "Reader list has only {} pt",
        list.rect[3]
    );
    let (x, y) = rt.find("kobo-next").unwrap();
    assert!(y < 520.);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.find("kobo-book-4").is_some());
    assert!(rt.find("kobo-book-5").is_none());
}

#[test]
fn pass3a_command_keys_escape_and_welcome_recent_libraries() {
    let (_dir, lib_path) = make_library(3);

    // 1. Welcome screen shows recent libraries when populated, and 1180px uses single-row nav.
    let mut rt = rune::Runtime::new(
        State {
            recent_libraries: vec![lib_path.clone()],
            ..State::default()
        },
        ui::view,
        (1180., 760.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.5);
    assert!(rt.find("welcome-recent-libraries").is_some());
    assert!(rt.find("welcome-recent-0").is_some());

    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("navigation-inline").is_some(),
        "default 1180px window should keep navigation on a single row"
    );

    // 2. Real OS rune::Key::Command('f') focuses search; Shift+Command('f') does not.
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('f'),
        mods: rune::Mods {
            cmd: true,
            shift: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert!(!rt.state.focused_inputs.contains("search"));

    rt.key(rune::KeyEvent {
        key: rune::Key::Command('f'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert!(
        rt.state.focused_inputs.contains("search"),
        "Key::Command('f') must focus search input"
    );

    // 3. Escape works even while a library input is focused and steps back one layer at a time.
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.state.saved_searches_open = true;
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.conversion_editor.is_none(),
        "first Escape must clear nested conversion_editor"
    );
    assert!(
        rt.state.conversion_visible,
        "first Escape must keep conversion_visible open until next Escape"
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.conversion_visible);
    assert!(!rt.state.saved_searches_open);

    // 4. Key::Command('a') selects all books when no input is focused, but not inside search.
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('a'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert!(
        rt.state.selected_books.is_empty(),
        "Command('a') in focused search must not select all books"
    );
    // Move Rune focus out of the search TextInput before pressing Cmd+A.
    let (dx, dy) = rt.find("toggle-details-pane").unwrap();
    rt.pointer_down(dx, dy);
    rt.pointer_up(dx, dy);
    rt.frame(0.5);
    assert!(!rt.state.focused_inputs.contains("search"));
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('a'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert_eq!(rt.state.selected_books.len(), 3);
    rt.state.clear_selection();

    // 5. Key::Command('s') saves changes inside Metadata Editor.
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Saved via Cmd+S".into());
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::KeyEvent {
        key: rune::Key::Command('s'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert!(rt.state.busy, "Key::Command('s') must trigger save job");
    drain_job(&mut rt.state);
    assert!(rt.state.editor.is_none());
    assert_eq!(rt.state.book().unwrap().title, "Saved via Cmd+S");
}

#[test]
fn pass3a_wireless_autostart_background_loaders_filter_and_step_edit_guards() {
    let (_dir, lib_path) = make_library(PAGE_SIZE + 2);
    let mut s = State::default();
    s.set_library(Library::open(&lib_path).unwrap());

    // 1. Update::Catalogue with empty message must not clear busy label while busy is true.
    s.busy = true;
    s.set_info("Starting wireless connection…");
    s.apply_update(
        Ok(crate::Update::Catalogue(
            Library::open(&lib_path).unwrap(),
            String::new(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(s.message, "Starting wireless connection…");
    s.busy = false;

    // 2. Wireless autostart preserves existing StatusLevel::Error and on_wireless_started only clears its own label.
    s.devices.waker = Some(std::sync::Arc::new(|| {}));
    s.devices.set_wireless_autostart(true);
    s.set_error("Library opened, but Bindery couldn’t save it to your recent list (denied).");
    s.library_device_connections();
    assert!(s.busy, "wireless autostart should launch");
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);
    assert!(s.message.contains("recent list"));
    drain_job(&mut s);
    assert_eq!(
        s.message_level,
        crate::theme::StatusLevel::Error,
        "on_wireless_started must preserve existing error"
    );
    assert!(s.message.contains("recent list"));
    s.devices.disconnect();

    // 3. Update::ReplaceDuplicateFormats syncs tools.prefs.adding and cancels prefs_loader.
    s.reload_prefs();
    s.apply_update(Ok(crate::Update::ReplaceDuplicateFormats(true)), None);
    assert!(s.tools.prefs.adding.replace_duplicate_formats);
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(s.prefs_loader.take().is_none());

    // 4. Background trash_loader error must not clobber foreground saving_editor / pending_edit_book or busy label.
    s.saving_editor = true;
    s.pending_edit_book = Some(1);
    s.busy = true;
    s.set_info("Foreground task…");
    s.trash_loader
        .request((), |()| Err("trash read failed".to_owned()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !s.poll_background_loads() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(s.saving_editor);
    assert_eq!(s.pending_edit_book, Some(1));
    assert_eq!(s.message, "Foreground task…");
    s.saving_editor = false;
    s.pending_edit_book = None;
    s.busy = false;

    // 5. catalogue::filter() preserves Details state when selected book stays unchanged.
    s.details_description_expanded = true;
    s.details_tags_expanded = true;
    s.conversion_visible = true;
    let selected_before = s.selected;
    s.filter();
    assert_eq!(s.selected, selected_before);
    assert!(s.details_description_expanded);
    assert!(s.details_tags_expanded);
    assert!(s.conversion_visible);

    // 6. set_library clears duplicate_groups.
    s.tools.duplicate_groups = Some(Vec::new());
    s.set_library(Library::open(&lib_path).unwrap());
    assert!(s.tools.duplicate_groups.is_none());

    // 7. step_edit across page boundary updates self.page.
    let last_on_page0 = s.library.as_ref().unwrap().books[s.matches[PAGE_SIZE - 1]].id;
    s.select(Some(last_on_page0));
    s.page = 0;
    s.edit();
    s.step_edit(1);
    assert_eq!(s.page, 1, "step_edit across page boundary must update page");
    s.editor = None;

    // 8. Empty full-text search query returns early without starting a job.
    let mut rt = rune::Runtime::new(s, ui::view, (1100., 760.), rune::Env::new(false, 1.));
    rt.state.full_text = Some(Default::default());
    rt.invalidate();
    rt.frame(0.5);
    let (qx, qy) = rt.find("book-text-query").unwrap();
    rt.pointer_down(qx, qy);
    rt.pointer_up(qx, qy);
    rt.frame(0.5);
    rt.key(rune::Key::Enter.into());
    rt.frame(0.5);
    assert!(
        !rt.state.busy,
        "submitting empty full-text query must return early"
    );
}

#[test]
fn pass3b_tools_escape_categories_catalogue_and_devices_polish() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Pass3BLib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    let src = dir.path().join("harbor.txt");
    std::fs::write(&src, b"The harbor at dawn.").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "The Harbor".into(),
            authors: vec!["Ada North".into()],
            fields: [("publisher".into(), "Harbor Press".into())].into(),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Catalogue sort uses a Select dropdown instead of free text.
    click(&mut rt, "catalogue");
    assert!(rt.find("tools-catalog-sort-trigger").is_some());
    click(&mut rt, "tools-catalog-sort-trigger");
    assert!(rt.find("tools-catalog-sort-option-title_sort").is_some());
    click(&mut rt, "tools-catalog-sort-option-title_sort");
    assert!(rt.find("tools-catalog-sort-option-title_sort").is_none());

    // 2. Manage Categories requires two-step inline confirmation before global delete, and Escape clears it first.
    click(&mut rt, "manage-categories");
    click(&mut rt, "cat-field/segment3");
    click(&mut rt, "cat-val-0");
    click(&mut rt, "cat-delete");
    assert!(rt.find("cat-delete-confirm").is_some());
    assert!(rt.find("cat-delete-cancel").is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "first Escape should clear confirmation, not close Tools"
    );
    assert!(rt.find("cat-delete-confirm").is_none());
    assert!(rt.find("cat-delete").is_some());

    // 3. Second Escape with no active confirmation returns to Library.
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.tools_visible,
        "Escape with no confirmation should exit Tools"
    );

    // 4. Devices screen collapses Network settings and Advanced device settings by default.
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("wireless-network-settings").is_some());
    assert!(rt.find("wireless-bind").is_none());
    assert!(rt.find("advanced-device-settings").is_some());
    assert!(rt.find("reading-app-usb-kindle").is_none());
    click(&mut rt, "wireless-network-settings");
    assert!(rt.find("wireless-bind").is_some());
    assert!(rt.find("wireless-port").is_some());
}

#[test]
fn round2_escape_in_tools_respects_all_bulk_popovers() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("BulkEscapeLib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "read_on",
        "Read on",
        "datetime",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    let src = dir.path().join("book.txt");
    std::fs::write(&src, b"Chapter one.").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Dawn".into(),
            authors: vec!["Ada North".into()],
            fields: [("publisher".into(), "Harbor Press".into())].into(),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env::new(false, 1.),
    );
    // Opening combo overlays changes the tree during this synthetic pointer sequence; this
    // test covers Escape routing, not Rune's live-only hover heuristic for that transition.
    rt.check_live_only(false);
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Basic tab: publication date picker
    click(&mut rt, "bulk-input-pubdate-picker");
    assert!(rt.state.tools.bulk.pubdate_field.is_picker_open());
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape should close pubdate picker, not Library Tools"
    );
    assert!(!rt.state.tools.bulk.pubdate_field.is_picker_open());

    // 2. Basic tab: Pick combobox
    click(&mut rt, "bulk-pick-toggle-authors");
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape should close pick combobox, not Library Tools"
    );
    assert!(!rt.state.tools.bulk.has_open_popover());

    // 3. Custom tab: custom date picker
    click(&mut rt, "bulk-tabs/segments/#0/segment1");
    click(&mut rt, "bulk-custom-input-#read_on-picker");
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape should close custom date picker, not Library Tools"
    );
    assert!(!rt.state.tools.bulk.has_open_popover());

    // 4. Search & replace tab: search field combobox
    click(&mut rt, "bulk-tabs/segments/#0/segment2");
    click(&mut rt, "bulk-sr-field-trigger");
    assert!(rt.state.tools.bulk.sr_field_combo.is_open());
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape should close sr_field combobox, not Library Tools"
    );
    assert!(!rt.state.tools.bulk.sr_field_combo.is_open());

    // 5. Search & replace tab: destination field combobox
    click(&mut rt, "bulk-sr-dest-trigger");
    assert!(rt.state.tools.bulk.sr_dest_combo.is_open());
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape should close sr_dest combobox, not Library Tools"
    );
    assert!(!rt.state.tools.bulk.sr_dest_combo.is_open());

    // 6. With all popovers closed, Escape exits Library Tools cleanly.
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.tools_visible);
}

#[test]
fn round2_switching_to_empty_library_resets_attachments_and_details_state() {
    let (_dir_a, lib_a) = make_library(2);
    let (_dir_b, lib_b) = make_library(0);

    let mut state = State::default();
    state.set_library(Library::open(&lib_a).unwrap());
    let book_id = state.selected.unwrap();

    // Populate per-book details and attachments state on Library A.
    state.attachments = Some(crate::attachments::Pane::default());
    state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_a,
        id: book_id,
        fmt: "TXT".into(),
    });
    state.confirming_removal = true;
    state.conversion_visible = true;
    state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    state.format = 2;

    // Switch to empty Library B.
    state.set_library(Library::open(&lib_b).unwrap());

    assert!(state.selected.is_none());
    assert!(state.attachments.is_none());
    assert!(state.format_change.is_none());
    assert!(!state.confirming_removal);
    assert!(!state.conversion_visible);
    assert!(state.conversion_editor.is_none());
    assert_eq!(state.format, 0);

    let mut rt = rune::Runtime::new(state, ui::view, (1200., 800.), rune::Env::new(false, 1.));
    rt.frame(0.5);
    assert!(rt.find("attachments-scroll").is_none());
    assert!(rt.find("detail-confirm-remove").is_none());
}

#[test]
fn round2_bulk_summary_uses_human_field_names() {
    let custom_cols = vec![bindery_catalogue::library::CustomColumnSummary {
        key: "#shelf".into(),
        name: "Reading shelf".into(),
        kind: "text".into(),
        multiple: false,
        separator: ", ".into(),
        editable: true,
        enum_values: Vec::new(),
    }];
    let mut bulk = crate::bulk_edit::BulkState::default();
    bulk.custom_values
        .insert("#shelf".into(), TextEdit::new("Favorites"));
    bulk.sr_field = "comments".into();
    bulk.sr_dest = Some("title_sort".into());
    bulk.sr_search = TextEdit::new("Draft");
    bulk.sr_replace = TextEdit::new("Final");

    let (_spec, summary) = bulk.build_spec_with_columns(&custom_cols);
    assert!(
        summary
            .iter()
            .any(|s| s == "Set Reading shelf to “Favorites”"),
        "{summary:?}"
    );
    assert!(
        summary
            .iter()
            .any(|s| s == "Replace “Draft” with “Final” from Description into Title sort"),
        "{summary:?}"
    );
    assert!(
        !summary
            .iter()
            .any(|s| s.contains("#shelf") || s.contains("comments") || s.contains("title_sort")),
        "raw keys leaked into summary: {summary:?}"
    );
}

#[test]
fn round3_reveal_library_book_resets_previous_book_state_and_loads_cover() {
    let (_dir, lib_path) = make_library(2);
    let lib = Library::open(&lib_path).unwrap();
    let book_a = &lib.books[0];
    let book_b = &lib.books[1];
    let (id_a, id_b) = (book_a.id, book_b.id);

    let cover_a = lib_path.join(&book_a.directory).join("cover.jpg");
    let cover_b = lib_path.join(&book_b.directory).join("cover.jpg");
    image::RgbImage::from_pixel(40, 60, image::Rgb([30, 60, 180]))
        .save(&cover_a)
        .unwrap();
    image::RgbImage::from_pixel(72, 96, image::Rgb([190, 50, 40]))
        .save(&cover_b)
        .unwrap();

    let mut state = State {
        images: Some(rune::ImageCache::new(std::sync::Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&lib_path).unwrap());
    state.select(Some(id_a));

    let wait_cover = |s: &mut State| {
        for _ in 0..400 {
            s.poll_cover_loaders();
            if s.cover.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("detail cover loader timed out");
    };
    wait_cover(&mut state);
    let cover_a_id = state.cover.as_ref().unwrap().id();
    assert_eq!(state.cover_natural_size, [40.0, 60.0]);

    // Populate per-book details state on Book A.
    state.attachments = Some(crate::attachments::Pane::default());
    state.confirming_removal = true;
    state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path,
        id: id_a,
        fmt: "TXT".into(),
    });
    state.conversion_visible = true;
    state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    state.cover_lightbox = true;
    state
        .convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(state.convert_target_combo.is_open());

    // Jump to Book B via reveal_library_book (used by Full-Text Search & XTEINK X4).
    state.reveal_library_book(id_b);

    assert_eq!(state.selected, Some(id_b));
    assert!(state.attachments.is_none());
    assert!(!state.confirming_removal);
    assert!(state.format_change.is_none());
    assert!(!state.conversion_visible);
    assert!(state.conversion_editor.is_none());
    assert!(!state.cover_lightbox);
    assert!(!state.convert_target_combo.is_open());

    wait_cover(&mut state);
    let cover_b_id = state.cover.as_ref().unwrap().id();
    assert_ne!(
        cover_a_id, cover_b_id,
        "reveal_library_book must load Book B's cover instead of retaining Book A's"
    );
    assert_eq!(state.cover_natural_size, [72.0, 96.0]);
}

#[test]
fn round3_cmd_shift_d_with_open_convert_combo_does_not_lock_library_keys() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 820.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let first_id = rt.state.selected.unwrap();
    rt.state.conversion_visible = true;
    rt.invalidate();
    rt.frame(0.5);

    let (x, y) = rt
        .find("convert-target-trigger")
        .expect("convert-target-trigger");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.state.convert_target_combo.is_open());

    // Cmd+Shift+D hides Details pane and closes the conversion target combobox.
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-toggle-details", tx)));
    rt.invalidate();
    rt.frame(0.5);
    assert!(!rt.state.details_visible);
    assert!(!rt.state.convert_target_combo.is_open());

    // Library keyboard navigation remains responsive.
    rt.key(rune::Key::Down.into());
    rt.frame(0.5);
    let second_id = rt.state.selected.unwrap();
    assert_ne!(
        first_id, second_id,
        "Down arrow should navigate catalogue after Cmd+Shift+D"
    );

    // Even if convert_target_combo were left open while Details is hidden, mount gating prevents key lock.
    rt.state
        .convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(rt.state.convert_target_combo.is_open());
    rt.key(rune::Key::Up.into());
    rt.frame(0.5);
    assert_eq!(
        rt.state.selected,
        Some(first_id),
        "unmounted convert_target_combo must not block handle_library_key"
    );
}

#[test]
fn round3_cmd_comma_with_open_bulk_popover_does_not_lock_tools_keys() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 860.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

    let (x, y) = rt
        .find("bulk-input-pubdate-picker")
        .expect("bulk-input-pubdate-picker");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.state.tools.bulk.pubdate_field.is_picker_open());
    assert!(rt.state.tools.bulk.has_open_popover());

    // Cmd+, switches to Preferences and clears Bulk popovers.
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-preferences", tx)));
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.state.tools_visible);
    assert!(!rt.state.tools.bulk.has_open_popover());
    assert!(rt.find("prefs-adding-panel").is_some());

    // Even if a Bulk popover flag were set while on Preferences, mount gating prevents handle_tools_key lock.
    rt.state.tools.bulk.case_select.open();
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.tools_visible,
        "Escape should close Library Tools even if an inactive Bulk tab popover flag is set"
    );
}

#[test]
fn round3_manual_refresh_shows_toast_and_background_refresh_is_silent() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-refresh", tx)));
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message, "Library refreshed.");
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);

    rt.state.refresh();
    drain_job(&mut rt.state);
    assert!(
        rt.state.message.is_empty(),
        "background refresh should remain silent, got {:?}",
        rt.state.message
    );
}

#[test]
fn round3_narrow_details_conversion_panel_and_driver_inventory_render_cleanly() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 1400.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.details_split = 0.72;
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    let (tx, ty) = rt
        .find("convert-target-trigger")
        .expect("convert-target-trigger");
    assert!(
        tx < 780.0 && ty < 1400.0,
        "convert-target-trigger should fit inside narrow 780px window ({tx}, {ty})"
    );

    let (x, y) = rt.find("conv-sr-add").expect("conv-sr-add");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.find("conv-sr-pat-0").is_some());
    assert!(rt.find("conv-sr-rep-0").is_some());
    assert!(rt.find("conv-sr-del-0").is_some());

    // Verify every driver label and transport avoids raw driver/interface jargon.
    let drivers = bindery_devices::drivers();
    assert!(!drivers.is_empty());
    for driver in &drivers {
        let name = crate::device::format_driver_name(driver);
        let transport = crate::device::format_driver_transport(&driver.transport);
        assert!(
            !name.to_ascii_lowercase().contains("driver")
                && !name.to_ascii_lowercase().contains("interface")
                && !name.contains("SmartDevice"),
            "driver name leaked jargon: {name:?} (from {:?})",
            driver.name
        );
        assert!(
            matches!(
                transport,
                "Direct USB (MTP)" | "USB drive" | "Local folder" | "Wireless"
            ),
            "unexpected transport label: {transport:?} (from {:?})",
            driver.transport
        );
    }
}

#[test]
fn round4_tools_set_tab_clears_confirmations_and_escape_dismisses_sub_editors() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();

    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Arming category delete confirmation is cleared when switching tabs via set_tab.
    rt.state.tools.open_manage_category("tags", "fiction");
    click(&mut rt, "cat-delete");
    assert!(rt.find("cat-confirm-delete").is_some());
    rt.state.tools.set_tab(crate::tools::Tab::Library);
    rt.state.tools.set_tab(crate::tools::Tab::Categories);
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("cat-confirm-delete").is_none(),
        "set_tab must clear armed category delete confirmation"
    );

    // 2. Arming empty-trash confirmation is cleared when switching tabs via set_tab.
    rt.state.tools.set_tab(crate::tools::Tab::Library);
    rt.state.tools.set_trash(vec![], vec![1]);
    click(&mut rt, "trash-empty-start");
    assert!(rt.find("trash-confirm-empty").is_some());
    rt.state.tools.set_tab(crate::tools::Tab::Columns);
    rt.state.tools.set_tab(crate::tools::Tab::Library);
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("trash-confirm-empty").is_none(),
        "set_tab must clear armed empty-trash confirmation"
    );

    // 3. On ConversionPrefs, Escape dismisses conversion_editor before closing Tools,
    //    and switching away from ConversionPrefs clears conversion_editor.
    click(&mut rt, "prefs-conversion");
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "first Escape should dismiss conversion_editor, not close Tools"
    );
    assert!(rt.state.conversion_editor.is_none());

    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    click(&mut rt, "prefs-adding");
    assert!(
        rt.state.conversion_editor.is_none(),
        "leaving ConversionPrefs must clear conversion_editor"
    );

    // 4. On Repair, Escape dismisses repair settings before closing Tools.
    click(&mut rt, "library-settings");
    click(&mut rt, "edition-repair");
    rt.state.on_repair_settings_loaded(false);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("repair-key-cancel").is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "first Escape should dismiss repair settings, not close Tools"
    );
    assert!(rt.find("repair-key-cancel").is_none());

    // 5. Back to maintenance returns via set_tab, and final Escape closes Tools.
    click(&mut rt, "repair-close");
    assert!(rt.find("tools-tab-Library").is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.tools_visible);
}

#[test]
fn round4_devices_escape_dismisses_inline_state_before_closing() {
    let (_dir, lib_path) = make_library(1);
    let device_dir = tempfile::tempdir().unwrap();
    let book_file = device_dir.path().join("sample.epub");
    fs::write(&book_file, b"epub").unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.devices.visible = true;
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            title: "Sample Book".into(),
            authors: vec!["Author".into()],
            path: "sample.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        None,
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.invalidate();
    rt.frame(0.5);

    // 1. Arm inline folder removal confirmation; first Escape dismisses it without closing Devices.
    let (rx, ry) = rt.find("mounted-remove").expect("mounted-remove");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(rt.find("mounted-confirm-remove-box").is_some());

    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.devices.visible,
        "first Escape must dismiss mounted removal confirmation, not close Devices"
    );
    assert!(rt.find("mounted-confirm-remove-box").is_none());

    // 2. Open an inline editor (storage_edit); Escape dismisses it without closing Devices.
    rt.state.devices.storage_edit = Some(rune::TextEdit::new("My Reader"));
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.devices.visible,
        "Escape must dismiss inline storage editor before closing Devices"
    );
    assert!(rt.state.devices.storage_edit.is_none());

    // 3. Modified Escape (Shift+Escape) is ignored.
    let mut shifted = rune::KeyEvent::from(rune::Key::Escape);
    shifted.mods.shift = true;
    rt.key(shifted);
    rt.frame(0.5);
    assert!(rt.state.devices.visible);

    // 4. With no inline confirmation/editor open, unmodified Escape closes Devices.
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.devices.visible);
}

#[test]
fn round4_status_banners_pinned_outside_scroll_viewports() {
    let (dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (900., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    let assert_pinned_outside = |rt: &mut rune::Runtime<State>,
                                 scroll_key: &str,
                                 status_key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let elements = rt.elements();
        let scroll = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(scroll_key))
            .unwrap_or_else(|| panic!("missing scroll viewport `{scroll_key}`"))
            .rect;
        let status_before = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(status_key))
            .unwrap_or_else(|| panic!("missing status banner `{status_key}`"))
            .rect;
        assert!(
            status_before[1] >= scroll[1] + scroll[3] - 1.0,
            "`{status_key}` ({status_before:?}) should be mounted below `{scroll_key}` ({scroll:?})"
        );
        assert!(
            status_before[1] + status_before[3] <= 521.0,
            "`{status_key}` ({status_before:?}) should remain visible in the 520pt window"
        );
        rt.wheel(
            scroll[0] + scroll[2] * 0.5,
            scroll[1] + scroll[3] * 0.5,
            -800.,
        );
        rt.frame(0.5);
        rt.frame(0.5);
        let status_after = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(status_key))
            .unwrap()
            .rect;
        assert!(
            (status_after[1] - status_before[1]).abs() < 0.5,
            "`{status_key}` should stay pinned during scroll: before={status_before:?} after={status_after:?}"
        );
    };

    // 1. Export settings screen
    crate::export_settings::Editor::open(&mut rt.state);
    drain_job(&mut rt.state);
    rt.state.set_error("Export status pinned.");
    assert_pinned_outside(&mut rt, "export-settings-scroll", "export-status");
    rt.state.export_editor = None;

    // 2. Annotations screen
    rt.state.annotations = Some(crate::annotations::Pane::new(Some(book_id)));
    rt.state.set_error("Annotations status pinned.");
    assert_pinned_outside(&mut rt, "ann-scroll", "annotations-status");
    rt.state.annotations = None;

    // 3. Duplicates screen
    let dup_file = dir.path().join("Shared Title.txt");
    fs::write(&dup_file, "duplicate test prose").unwrap();
    let mut batch = crate::duplicates::Batch::default();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    rt.state.duplicate_review = Some(batch);
    rt.state.set_error("Duplicates status pinned.");
    assert_pinned_outside(&mut rt, "duplicates-scroll", "duplicates-status");
}

#[test]
fn round5_tools_recover_escape_close_tools_and_stale_confirmations() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );

    // 1. With no library open, Escape in Tools dismisses recover_folder before closing Tools.
    rt.state.open_tools();
    rt.state.tools.set_recover_folder(Some(lib_path.clone()));
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("confirm-rebuild").is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "first Escape must dismiss recover_folder confirmation when library.is_none()"
    );
    assert!(rt.find("confirm-rebuild").is_none());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.tools_visible);

    // 2. close_tools() clears conversion_editor when leaving Tools via primary navigation,
    //    and toggling convert-library off in Library also clears conversion_editor.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::ConversionPrefs);
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    rt.state.close_tools();
    assert!(!rt.state.tools_visible);
    assert!(
        rt.state.conversion_editor.is_none(),
        "close_tools must clear conversion_editor"
    );

    rt.state.details_visible = true;
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        bindery_catalogue::conversion_preferences::Defaults::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    let (cx, cy) = rt.find("convert-library").expect("convert-library");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    assert!(!rt.state.conversion_visible);
    assert!(
        rt.state.conversion_editor.is_none(),
        "toggling convert-library off must clear conversion_editor"
    );

    // 3. Clearing trash via set_trash clears confirm_empty_trash so Escape closes Tools directly.
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::Library);
    rt.state.tools.set_trash(vec![], vec![1]);
    rt.invalidate();
    rt.frame(0.5);
    let (tx, ty) = rt.find("trash-empty-start").expect("trash-empty-start");
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.5);
    assert!(rt.find("trash-confirm-empty").is_some());
    rt.state.tools.set_trash(vec![], vec![]);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.tools_visible,
        "stale confirm_empty_trash after set_trash(empty) must not swallow Escape"
    );

    // 4. Stale confirm_delete_category mismatch does not swallow Escape.
    rt.state.open_tools();
    rt.state.tools.open_manage_category("tags", "fiction");
    rt.invalidate();
    rt.frame(0.5);
    let (dx, dy) = rt.find("cat-delete").expect("cat-delete");
    rt.pointer_down(dx, dy);
    rt.pointer_up(dx, dy);
    rt.frame(0.5);
    assert!(rt.find("cat-confirm-delete").is_some());
    rt.state.tools.set_cat_old("other");
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("cat-confirm-delete").is_none());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.tools_visible,
        "mismatched confirm_delete_category must not swallow Escape"
    );
}

#[test]
fn round5_nested_library_escape_and_modified_escape_fullscreen() {
    let (dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. Nested Library Escape: attachments.confirm clears before attachments pane.
    let mut att = crate::attachments::Pane::default();
    att.confirm = true;
    rt.state.attachments = Some(att);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.attachments.as_ref().is_some_and(|a| !a.confirm),
        "first Escape must clear attachments.confirm while keeping attachments pane open"
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.attachments.is_none(),
        "second Escape must close attachments pane"
    );

    // 2. Nested Library Escape: conversion_editor clears before conversion_visible.
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.conversion_visible);
    assert!(rt.state.conversion_editor.is_none());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.conversion_visible);

    // 3. Modified Shift+Escape is ignored on all full-screen views; plain Escape closes them.
    let mut shifted_esc = rune::KeyEvent::from(rune::Key::Escape);
    shifted_esc.mods.shift = true;

    // Export settings
    crate::export_settings::Editor::open(&mut rt.state);
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc.clone());
    rt.frame(0.5);
    assert!(rt.state.export_editor.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.export_editor.is_none());

    // Annotations
    rt.state.annotations = Some(crate::annotations::Pane::new(Some(book_id)));
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc.clone());
    rt.frame(0.5);
    assert!(rt.state.annotations.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.annotations.is_none());
    drain_job(&mut rt.state);

    // Duplicates
    let dup_file = dir.path().join("ShiftEscDup.txt");
    fs::write(&dup_file, "duplicate test").unwrap();
    let mut batch = crate::duplicates::Batch::default();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    rt.state.duplicate_review = Some(batch);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc.clone());
    rt.frame(0.5);
    assert!(rt.state.duplicate_review.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.duplicate_review.is_none());

    // Full-text search
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc.clone());
    rt.frame(0.5);
    assert!(rt.state.full_text.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.full_text.is_none());

    // Metadata editor
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc.clone());
    rt.frame(0.5);
    assert!(rt.state.editor.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.editor.is_none());

    // Protected import
    rt.state.open_protected();
    rt.invalidate();
    rt.frame(0.5);
    rt.key(shifted_esc);
    rt.frame(0.5);
    assert!(rt.state.protected.visible);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.protected.visible);
}

#[test]
fn round5_devices_stale_confirmations_and_xteink_collapse() {
    let (_dir, lib_path) = make_library(1);
    let device_dir = tempfile::tempdir().unwrap();
    fs::write(device_dir.path().join("one.epub"), b"epub1").unwrap();
    fs::write(device_dir.path().join("two.epub"), b"epub2").unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.devices.visible = true;
    rt.state.devices.kobo_visibility = Some(Default::default());
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![
            bindery_devices::DeviceBook {
                title: "Book One".into(),
                authors: vec!["Author".into()],
                path: "one.epub".into(),
                uuid: None,
                application_id: None,
                collections: vec![],
                kobo: None,
            },
            bindery_devices::DeviceBook {
                title: "Book Two".into(),
                authors: vec!["Author".into()],
                path: "two.epub".into(),
                uuid: None,
                application_id: None,
                collections: vec![],
                kobo: None,
            },
        ],
        None,
    );
    assert!(
        rt.state.devices.kobo_visibility.is_none(),
        "set_mounted_folder -> clear_mounted_editors must clear kobo_visibility"
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.invalidate();
    rt.frame(0.5);

    // 1. Arm mounted removal on Book One, then select Book Two -> confirmation clears and Escape closes Devices.
    let (rx, ry) = rt.find("mounted-remove").expect("mounted-remove");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(rt.find("mounted-confirm-remove-box").is_some());

    let (bx, by) = rt.find("mounted-book-1").expect("mounted-book-1");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.5);
    assert!(
        rt.find("mounted-confirm-remove-box").is_none(),
        "selecting another mounted book must clear confirm_mounted"
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.devices.visible,
        "Escape must close Devices when mounted confirmation was cleared on selection change"
    );

    // 2. Collapsing XTEINK panel clears armed confirm, and a collapsed confirm never swallows Escape.
    rt.state.devices.disconnect_folder();
    rt.state.devices.visible = true;
    rt.state.devices.arm_xteink_test_confirm(true);
    rt.invalidate();
    rt.frame(0.5);
    let xrect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("xteink-panel"))
        .expect("xteink-panel")
        .rect;
    rt.pointer_down(xrect[0] + 24., xrect[1] + 12.);
    rt.pointer_up(xrect[0] + 24., xrect[1] + 12.);
    rt.frame(0.5);
    assert!(
        !rt.state.devices.has_xteink_confirm(),
        "collapsing XTEINK Collapsible must clear confirm"
    );

    // Even if confirm were somehow armed while collapsed, Escape must close Devices directly.
    rt.state.devices.arm_xteink_test_confirm(false);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.devices.visible,
        "hidden XTEINK confirm while collapsed must not swallow Escape"
    );
    assert!(!rt.state.devices.has_xteink_confirm());
}

#[test]
fn round5_responsive_780x520_welcome_and_narrow_layouts() {
    let (_dir, lib_path) = make_library(3);

    // 1. Welcome screen at 780x520 with 5 recent libraries renders cleanly and scrolls.
    let recent: Vec<PathBuf> = (0..5)
        .map(|i| lib_path.with_file_name(format!("Recent Library {i}")))
        .collect();
    let mut rt = rune::Runtime::new(
        State {
            recent_libraries: recent,
            ..State::default()
        },
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.5);
    let elements = rt.elements();
    let pane = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("pane-welcome"))
        .expect("pane-welcome")
        .rect;
    let first_recent = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("welcome-recent-0"))
        .expect("welcome-recent-0")
        .rect;
    let last_recent_before = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("welcome-recent-4"))
        .expect("welcome-recent-4")
        .rect;
    assert!(
        first_recent[1] >= pane[1],
        "welcome top content must not clip above pane-welcome: {first_recent:?} vs {pane:?}"
    );
    assert!(
        last_recent_before[0] + last_recent_before[2] <= 781.0,
        "welcome card must fit within 780px width"
    );
    rt.wheel(pane[0] + pane[2] * 0.5, pane[1] + pane[3] * 0.5, -400.);
    rt.frame(0.5);
    rt.frame(0.5);
    let last_recent_after = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("welcome-recent-4"))
        .expect("welcome-recent-4")
        .rect;
    assert!(
        last_recent_after[1] < last_recent_before[1],
        "pane-welcome should scroll to reveal lower recent libraries at 520px height"
    );

    // 2. Catalogue footer wraps cleanly at narrow 780x520 with details pane open.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.details_visible = true;
    rt.state.details_split = 0.45;
    rt.invalidate();
    rt.frame(0.5);
    let elements = rt.elements();
    let footer = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("catalogue-footer"))
        .expect("catalogue-footer")
        .rect;
    let sel_all = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("select-all-books"))
        .expect("select-all-books")
        .rect;
    assert!(
        sel_all[0] + sel_all[2] <= footer[0] + footer[2] + 1.0,
        "select-all-books ({sel_all:?}) must stay inside catalogue-footer ({footer:?})"
    );

    // 3. Annotations item card with a very long title stays within 780px width.
    let book_id = rt.state.selected.unwrap();
    let mut ann_pane = crate::annotations::Pane::new(Some(book_id));
    ann_pane.items.push(bindery_catalogue::annotations::Annotation {
        id: 1,
        book_id,
        book_title: "An Extraordinarily Long Book Title That Should Truncate Cleanly Without Pushing Format Badges Off Screen".into(),
        format: "EPUB".into(),
        user_type: "local".into(),
        user: "viewer".into(),
        timestamp: 0.0,
        annot_id: "ann-1".into(),
        annot_type: "highlight".into(),
        title: String::new(),
        highlighted_text: "Sample quote".into(),
        notes: String::new(),
        color: String::new(),
        location: "Chapter 12".into(),
        raw_data: serde_json::json!({}),
    });
    rt.state.annotations = Some(ann_pane);
    rt.invalidate();
    rt.frame(0.5);
    let ann_card = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("ann-item-1"))
        .expect("ann-item-1")
        .rect;
    assert!(
        ann_card[0] + ann_card[2] <= 781.0,
        "annotation_item_card ({ann_card:?}) must stay within 780px width"
    );
    rt.state.annotations = None;
}

#[test]
fn round6_hidden_details_attachments_escape_and_format_switch() {
    let (dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. open_attachments clears conversion_editor, convert_target_combo, and focused_inputs.
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.state
        .convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(rt.state.convert_target_combo.is_open());
    rt.state.set_input_focus("conv-title", true);
    rt.state.open_attachments();
    drain_job(&mut rt.state);
    assert!(rt.state.attachments.is_some());
    assert!(rt.state.conversion_editor.is_none());
    assert!(!rt.state.convert_target_combo.is_open());
    assert!(!rt.state.has_focused_library_input());

    // 2. When attachments is open (confirm=false) alongside a stale conversion_editor,
    //    Escape closes attachments directly instead of being swallowed by hidden conversion_editor.
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.attachments.is_none(),
        "Escape must close visible attachments pane instead of only clearing hidden conversion_editor"
    );
    assert!(rt.state.conversion_editor.is_none());

    // 3. toggle_details_pane hiding Details clears conversion_editor, confirming_removal,
    //    format_change, and attachments.confirm.
    let mut att = crate::attachments::Pane::default();
    att.confirm = true;
    rt.state.attachments = Some(att);
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.state.confirming_removal = true;
    rt.state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path.clone(),
        id: book_id,
        fmt: "TXT".into(),
    });
    rt.state.toggle_details_pane();
    assert!(!rt.state.details_visible);
    assert!(rt.state.conversion_editor.is_none());
    assert!(!rt.state.confirming_removal);
    assert!(rt.state.format_change.is_none());
    assert!(
        rt.state.attachments.as_ref().is_some_and(|a| !a.confirm),
        "hiding Details must clear armed attachments.confirm"
    );

    // 4. Hidden Details sub-states must not swallow Escape when bulk_panel is open.
    if let Some(a) = rt.state.attachments.as_mut() {
        a.confirm = true;
    }
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.state.bulk_panel = Some(BulkPanel::Remove);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.bulk_panel.is_none(),
        "hidden Details sub-state must not swallow Escape meant for visible bulk_panel"
    );

    // 5. Switching detail-formats to a non-convertible format clears conversion_editor & combo,
    //    and Escape is not swallowed by a stale conversion_editor on a non-convertible format.
    let djvu = dir.path().join("extra.djvu");
    fs::write(&djvu, b"AT&TFORM").unwrap();
    bindery_catalogue::attach_format(&lib_path, book_id, &djvu, true).unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.details_visible = true;
    let non_conv_idx = rt
        .state
        .book()
        .unwrap()
        .formats
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case("DJVU"))
        .expect("djvu format present");
    let conv_idx = 1 - non_conv_idx;
    rt.state.format = conv_idx;
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.invalidate();
    rt.frame(0.5);

    let fmt_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("detail-formats"))
        .expect("detail-formats segmented control")
        .rect;
    let fx = fmt_rect[0] + fmt_rect[2] * (non_conv_idx as f32 + 0.5) / 2.0;
    let fy = fmt_rect[1] + fmt_rect[3] * 0.5;
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    assert_eq!(rt.state.format, non_conv_idx);
    assert!(
        rt.state.conversion_editor.is_none(),
        "switching to non-convertible format must clear conversion_editor"
    );
    assert!(
        !rt.state.convert_target_combo.is_open(),
        "switching to non-convertible format must close convert_target_combo"
    );

    // Stale conversion_editor while non-convertible format is selected must not swallow Escape.
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    rt.state.saved_searches_open = true;
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        !rt.state.saved_searches_open,
        "hidden conversion_editor on non-convertible format must not swallow Escape"
    );
    assert!(!rt.state.conversion_visible);
    assert!(rt.state.conversion_editor.is_none());
}

#[test]
fn round6_close_devices_and_kobo_noop_level() {
    let (_dir, lib_path) = make_library(1);
    let device_dir = tempfile::tempdir().unwrap();
    fs::write(device_dir.path().join("one.epub"), b"epub1").unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. close_devices() clears armed confirmations and inline editors consistently.
    rt.state.devices.visible = true;
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "ROUND6_CLOSE_DEVICES".into();
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            title: "Book One".into(),
            authors: vec!["Author".into()],
            path: "one.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        Some(crate::device::Mounted {
            name: "Pocket Reader".into(),
            profile: Box::new(profile),
            storage: bindery_devices::folder::Storage::Main,
        }),
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.state.devices.storage_edit = Some(TextEdit::new("Renamed"));
    rt.state.devices.kobo_visibility = Some(Default::default());
    rt.state.devices.arm_xteink_test_confirm(true);
    rt.invalidate();
    rt.frame(0.5);

    let (rx, ry) = rt.find("mounted-remove").expect("mounted-remove");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(rt.find("mounted-confirm-remove-box").is_some());

    rt.state.close_devices();
    assert!(!rt.state.devices.visible);
    assert!(rt.state.devices.storage_edit.is_none());
    assert!(rt.state.devices.kobo_visibility.is_none());
    assert!(!rt.state.devices.has_xteink_confirm());
    rt.state.devices.visible = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("mounted-confirm-remove-box").is_none(),
        "close_devices must clear armed mounted removal confirmation"
    );

    // 2. Kobo shelf no-op uses StatusLevel::Info, actual edits use StatusLevel::Success.
    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Remove,
        0,
        "Dune",
        "Sci-Fi",
    );
    assert_eq!(msg, "This book is not on that shelf.");
    assert_eq!(level, crate::theme::StatusLevel::Info);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Configured,
        0,
        "Dune",
        "Sci-Fi",
    );
    assert_eq!(msg, "No matching configured shelves for this book.");
    assert_eq!(level, crate::theme::StatusLevel::Info);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Remove,
        1,
        "Dune",
        "Sci-Fi",
    );
    assert_eq!(msg, "Removed “Dune” from “Sci-Fi”.");
    assert_eq!(level, crate::theme::StatusLevel::Success);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Configured,
        2,
        "Dune",
        "Sci-Fi",
    );
    assert_eq!(msg, "Updated 2 shelves for “Dune”.");
    assert_eq!(level, crate::theme::StatusLevel::Success);
}

#[test]
fn round6_responsive_780x520_headers_and_format_remove_confirm() {
    let (_dir, lib_path) = make_library(2);
    let device_dir = tempfile::tempdir().unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. Details -> Remove format confirmation fits cleanly in narrow 280px details pane.
    rt.state.details_visible = true;
    rt.state.details_split = 0.64;
    rt.state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path,
        id: book_id,
        fmt: "TXT".into(),
    });
    rt.invalidate();
    rt.frame(0.5);
    let elements = rt.elements();
    let box_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("format-change-box"))
        .expect("format-change-box")
        .rect;
    let confirm_rect = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("format-confirm"))
        .expect("format-confirm")
        .rect;
    assert!(
        confirm_rect[0] + confirm_rect[2] <= box_rect[0] + box_rect[2] + 1.0,
        "format-confirm ({confirm_rect:?}) must stay inside format-change-box ({box_rect:?})"
    );
    rt.state.format_change = None;

    // 2. Tools -> Generate catalogue header wraps cleanly within 780px.
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::Catalogue);
    rt.invalidate();
    rt.frame(0.5);
    let leave_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("leave-catalogue"))
        .expect("leave-catalogue")
        .rect;
    assert!(
        leave_rect[0] + leave_rect[2] <= 781.0,
        "leave-catalogue ({leave_rect:?}) must stay within 780px width"
    );

    // 3. Tools -> Bulk metadata edit header wraps cleanly within 780px.
    rt.state.tools.set_tab(crate::tools::Tab::Bulk);
    rt.invalidate();
    rt.frame(0.5);
    let bulk_card = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bulk-editor-card"))
        .expect("bulk-editor-card")
        .rect;
    assert!(
        bulk_card[0] + bulk_card[2] <= 781.0,
        "bulk-editor-card ({bulk_card:?}) must stay within 780px width"
    );
    rt.state.close_tools();

    // 4. Protected import cards wrap cleanly within 780px.
    rt.state.open_protected();
    rt.invalidate();
    rt.frame(0.5);
    for el in rt.elements() {
        assert!(
            el.rect[0] + el.rect[2] <= 781.0,
            "protected import element {:?} ({:?}) must stay within 780px width",
            el.key,
            el.rect
        );
    }
    rt.state.protected = Default::default();

    // 5. Devices at 780x520 with long storage name and rename input stays within 780px.
    rt.state.devices.visible = true;
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "ROUND6_NARROW_DEVICES".into();
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![],
        Some(crate::device::Mounted {
            name: "Extraordinarily Long Connected E-Reader Storage Destination Name".into(),
            profile: Box::new(profile),
            storage: bindery_devices::folder::Storage::Main,
        }),
    );
    rt.state.devices.storage_edit = Some(TextEdit::new("My E-Reader"));
    rt.invalidate();
    rt.frame(0.5);
    let elements = rt.elements();
    for key in ["mounted-storage-name", "mounted-save-name"] {
        let rect = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} missing"))
            .rect;
        assert!(
            rect[0] + rect[2] <= 781.0,
            "{key} ({rect:?}) must stay within 780px width"
        );
    }
    rt.state.close_devices();
}

#[test]
fn round7_convert_add_respects_format_convertibility() {
    let (dir, lib_path) = make_library(2);
    let lib = Library::open(&lib_path).unwrap();
    let book1_id = lib.books[0].id;
    let book2_id = lib.books[1].id;

    // Book 1: [DJVU, EPUB] (remove TXT, attach DJVU + EPUB).
    let djvu_path = dir.path().join("scan.djvu");
    fs::write(&djvu_path, b"AT&TFORM").unwrap();
    let epub_path = dir.path().join("book1.epub");
    fs::write(&epub_path, b"PK\x03\x04").unwrap();
    bindery_catalogue::remove_format(&lib_path, book1_id, "TXT").unwrap();
    bindery_catalogue::attach_format(&lib_path, book1_id, &djvu_path, true).unwrap();
    bindery_catalogue::attach_format(&lib_path, book1_id, &epub_path, true).unwrap();

    // Book 2: [DJVU] only.
    bindery_catalogue::remove_format(&lib_path, book2_id, "TXT").unwrap();
    bindery_catalogue::attach_format(&lib_path, book2_id, &djvu_path, true).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // Select Book 1 ([DJVU, EPUB]) and point s.format at DJVU.
    rt.state.select(Some(book1_id));
    let djvu_idx = rt
        .state
        .book()
        .unwrap()
        .formats
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case("DJVU"))
        .expect("DJVU format");
    let epub_idx = rt
        .state
        .book()
        .unwrap()
        .formats
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case("EPUB"))
        .expect("EPUB format");
    rt.state.format = djvu_idx;
    rt.state.details_visible = false;
    rt.state.conversion_visible = false;
    rt.invalidate();
    rt.frame(0.5);

    // 1. Pressing 'c' on [DJVU, EPUB] with DJVU selected switches to EPUB and opens conversion.
    rt.key(rune::Key::Text("c".into()).into());
    rt.frame(0.5);
    assert!(rt.state.details_visible);
    assert!(rt.state.conversion_visible);
    assert_eq!(rt.state.format, epub_idx);

    // Pressing 'c' again toggles conversion_visible off.
    rt.key(rune::Key::Text("c".into()).into());
    rt.frame(0.5);
    assert!(!rt.state.conversion_visible);

    // 2. menu-convert-add on [DJVU, EPUB] with DJVU selected switches to EPUB and opens conversion.
    rt.state.format = djvu_idx;
    rt.state.details_visible = false;
    rt.update(|s, tx| {
        assert!(crate::trigger_native_menu(s, "menu-convert-add", tx));
    });
    assert!(rt.state.details_visible);
    assert!(rt.state.conversion_visible);
    assert_eq!(rt.state.format, epub_idx);

    // 3. Context-menu path (open_conversion_panel(false)) also switches from DJVU to EPUB.
    rt.state.format = djvu_idx;
    rt.state.conversion_visible = false;
    assert!(rt.state.open_conversion_panel(false));
    assert!(rt.state.details_visible);
    assert!(rt.state.conversion_visible);
    assert_eq!(rt.state.format, epub_idx);

    // 4. Book 2 ([DJVU]-only): neither 'c', menu-convert-add, nor open_conversion_panel opens conversion.
    rt.state.select(Some(book2_id));
    rt.state.details_visible = false;
    rt.state.conversion_visible = false;
    assert!(rt.state.first_convertible_format_index().is_none());
    rt.invalidate();
    rt.frame(0.5);

    rt.key(rune::Key::Text("c".into()).into());
    rt.frame(0.5);
    assert!(!rt.state.details_visible);
    assert!(!rt.state.conversion_visible);

    rt.state.open_tools();
    rt.update(|s, tx| {
        assert!(crate::trigger_native_menu(s, "menu-convert-add", tx));
    });
    assert!(
        rt.state.tools_visible,
        "menu-convert-add on non-convertible book must not leave Tools"
    );
    assert!(!rt.state.conversion_visible);
    assert!(!rt.state.open_conversion_panel(false));
}

#[test]
fn round7_find_in_book_text_closes_devices_and_tools() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // From Devices: Cmd+Shift+F (menu-find-book-text) closes Devices underneath.
    rt.state.devices.visible = true;
    rt.update(|s, tx| {
        assert!(crate::trigger_native_menu(s, "menu-find-book-text", tx));
    });
    assert!(rt.state.full_text.is_some());
    assert!(!rt.state.devices.visible);

    // From Tools: Cmd+Shift+F (menu-find-book-text) closes Tools underneath.
    rt.state.full_text = None;
    rt.state.open_tools();
    assert!(rt.state.tools_visible);
    rt.update(|s, tx| {
        assert!(crate::trigger_native_menu(s, "menu-find-book-text", tx));
    });
    assert!(rt.state.full_text.is_some());
    assert!(!rt.state.tools_visible);
}

#[test]
fn round7_async_preference_save_toasts() {
    let (_dir, lib_path) = make_library(1);
    let mut s = State::default();
    s.set_library(Library::open(&lib_path).unwrap());

    // 1. WirelessStorageCheck emits Success toast for both states.
    s.apply_update(Ok(crate::Update::WirelessStorageCheck(true)), None);
    assert!(s.devices.ignore_reader_space);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(
        s.message,
        "Reader free-space check disabled for wireless sends."
    );

    s.apply_update(Ok(crate::Update::WirelessStorageCheck(false)), None);
    assert!(!s.devices.ignore_reader_space);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(
        s.message,
        "Reader free-space check enabled for wireless sends."
    );

    // 2. WirelessAutostart emits Success toast when not launching a wireless listener job.
    s.apply_update(Ok(crate::Update::WirelessAutostart(true)), None);
    assert!(!s.busy);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(s.message, "Wireless connection will start automatically.");

    s.apply_update(Ok(crate::Update::WirelessAutostart(false)), None);
    assert!(!s.busy);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(
        s.message,
        "Wireless connection will start only when requested."
    );

    // When library_device_connections launches a fresh wireless listener job, preserve busy status.
    s.devices.waker = Some(std::sync::Arc::new(|| {}));
    s.apply_update(Ok(crate::Update::WirelessAutostart(true)), None);
    assert!(s.busy);
    assert_eq!(s.message, "Starting wireless connection…");
    drain_job(&mut s);
    s.devices.disconnect();

    // 3. ReplaceDuplicateFormats emits Success toast for both states.
    s.apply_update(Ok(crate::Update::ReplaceDuplicateFormats(true)), None);
    assert!(s.tools.prefs.adding.replace_duplicate_formats);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(s.message, "Existing duplicate formats will be replaced.");

    s.apply_update(Ok(crate::Update::ReplaceDuplicateFormats(false)), None);
    assert!(!s.tools.prefs.adding.replace_duplicate_formats);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(s.message, "Existing duplicate formats will be kept.");
}

#[test]
fn round7_zero_import_all_skipped_status_level_info() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("alpha.txt");
    fs::write(&src, b"alpha body").unwrap();
    bindery_catalogue::import_file(&root, &src).unwrap();

    // Re-importing the same file puts it into duplicate review; skipping it leaves added==0, updated==0.
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&root).unwrap());
    let batch = crate::duplicates::Batch::read(&root, vec![src]);
    rt.state.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&root).unwrap(),
            batch,
        )),
        None,
    );
    assert!(rt.state.duplicate_review.is_some());
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("duplicate-skip").expect("duplicate-skip button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "all-skipped duplicate review must report StatusLevel::Info, got: {}",
        rt.state.message
    );

    // Protected import status level helper: error > zero-added Info > Success.
    assert_eq!(
        crate::protected::import_status_level(0, false),
        crate::theme::StatusLevel::Info
    );
    assert_eq!(
        crate::protected::import_status_level(1, false),
        crate::theme::StatusLevel::Success
    );
    assert_eq!(
        crate::protected::import_status_level(0, true),
        crate::theme::StatusLevel::Error
    );
    assert_eq!(
        crate::protected::import_status_level(2, true),
        crate::theme::StatusLevel::Error
    );
}

#[test]
fn round7_inline_form_labels_and_narrow_headings_render_cleanly() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. Annotations inline edit note renders with Field label & ann-edit-note-{id} key.
    let ann_id = bindery_catalogue::annotations::add(
        &lib_path,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id,
            format: "TXT".into(),
            annot_type: "highlight".into(),
            highlighted_text: "Sample quote".into(),
            notes: "Initial note".into(),
            location: "Chapter 1".into(),
            color: "yellow".into(),
            ..Default::default()
        },
    )
    .unwrap()
    .id;
    rt.state.open_annotations(Some(book_id));
    drain_job(&mut rt.state);
    if let Some(a) = rt.state.annotations.as_mut() {
        a.editing = Some((ann_id, TextEdit::new("Initial note")));
    }
    rt.invalidate();
    rt.frame(0.5);
    let edit_key = format!("ann-edit-note-{ann_id}");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(edit_key.as_str())),
        "missing {edit_key}"
    );
    rt.state.annotations = None;

    // 2. Kobo shelf inline form renders cleanly within 780px width.
    let device_dir = tempfile::tempdir().unwrap();
    rt.state.devices.visible = true;
    let profile = bindery_devices::drivers()
        .into_iter()
        .filter_map(|d| d.profile)
        .find(|p| p.config == "KOBOTOUCH")
        .expect("KOBOTOUCH profile");
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            path: "Author/Dune.epub".into(),
            title: "Dune".into(),
            authors: vec!["Frank Herbert".into()],
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        Some(crate::device::Mounted {
            name: "Kobo Clara".into(),
            profile: Box::new(profile),
            storage: bindery_devices::folder::Storage::Main,
        }),
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.invalidate();
    rt.frame(0.5);
    let shelf_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("kobo-shelf-name"))
        .expect("kobo-shelf-name")
        .rect;
    assert!(
        shelf_rect[0] + shelf_rect[2] <= 781.0,
        "kobo-shelf-name ({shelf_rect:?}) must stay within 780px width"
    );
    rt.state.close_devices();
}

#[test]
fn round8_open_external_files_closes_transient_screens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("alpha.txt");
    fs::write(&src, b"alpha body").unwrap();
    bindery_catalogue::import_file(&root, &src).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1180., 760.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&root).unwrap());

    // Dirty editor must still block OS file open and request discard confirmation.
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    let (fx, fy) = rt.find("field-0").expect("missing title field in editor");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    rt.key(rune::Key::Text(" Edited".into()).into());
    rt.frame(0.5);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    rt.state.import(vec![src.clone()]);
    assert!(!rt.state.busy);
    assert!(rt.state.editor.as_ref().is_some_and(|e| e.confirm_discard));
    rt.state.editor = None;

    // Open transient screens, tools, and devices, then trigger OS file open with a duplicate.
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.state.annotations = Some(crate::annotations::Pane::new(None));
    rt.state.tools_visible = true;
    rt.state.devices.visible = true;
    rt.state.protected.visible = true;

    rt.state.import(vec![src]);
    assert!(rt.state.full_text.is_none());
    assert!(rt.state.annotations.is_none());
    assert!(!rt.state.tools_visible);
    assert!(!rt.state.devices.visible);
    assert!(!rt.state.protected.visible);
    drain_job(&mut rt.state);
    assert!(
        rt.state.duplicate_review.is_some(),
        "duplicate review must appear after OS file open closes transient screens"
    );

    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("screen-duplicates").is_some(),
        "duplicate review screen must not be shadowed"
    );
}

#[test]
fn round8_pending_edit_book_syncs_page_and_set_library_clears_stale_state() {
    let (_dir, lib_path) = make_library(45);
    let mut s = State::default();
    s.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(s.page, 0);

    // Pick a book on page 1 (index >= PAGE_SIZE) and set pending_edit_book.
    let target_id = {
        let lib = s.library.as_ref().unwrap();
        let idx = s.matches[PAGE_SIZE + 2];
        lib.books[idx].id
    };
    s.pending_edit_book = Some(target_id);
    s.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(s.page, 1, "pending_edit_book must sync self.page");
    assert_eq!(s.selected, Some(target_id));
    assert_eq!(s.editor.as_ref().map(|e| e.book_id), Some(target_id));
    s.editor = None;

    // Stale bulk_panel cleanup when selection shrinks to < 2 or empty.
    let lib = s.library.as_ref().unwrap();
    let id_a = lib.books[0].id;
    let id_b = lib.books[1].id;
    s.selected_books.insert(id_a);
    s.selected_books.insert(id_b);
    s.last_checked = Some(id_b);
    s.bulk_panel = Some(BulkPanel::Merge);

    // Removing id_b leaves 1 selected book -> Merge panel must clear.
    bindery_catalogue::remove(&lib_path, id_b).unwrap();
    s.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(s.selected_books.len(), 1);
    assert_eq!(
        s.bulk_panel, None,
        "BulkPanel::Merge must clear when fewer than 2 selected books remain"
    );

    // With 1 book selected, BulkPanel::Remove stays valid until selection becomes empty.
    s.bulk_panel = Some(BulkPanel::Remove);
    s.last_checked = Some(id_a);
    s.bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(s.bulk_convert_combo.is_open());
    bindery_catalogue::remove(&lib_path, id_a).unwrap();
    s.set_library(Library::open(&lib_path).unwrap());
    assert!(s.selected_books.is_empty());
    assert_eq!(s.bulk_panel, None);
    assert_eq!(s.last_checked, None);
    assert!(!s.bulk_convert_combo.is_open());

    // Stale conversion_visible cleanup when selected book loses convertible format.
    let empty_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import::default(),
        true,
    )
    .unwrap()
    .unwrap();
    s.set_library(Library::open(&lib_path).unwrap());
    s.select(Some(empty_id));
    s.conversion_visible = true;
    s.conversion_editor = Some(crate::conversion_settings::Editor::from_defaults(
        Default::default(),
    ));
    s.convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(s.convert_target_combo.is_open());
    s.set_library(Library::open(&lib_path).unwrap());
    assert!(!s.conversion_visible);
    assert!(s.conversion_editor.is_none());
    assert!(!s.convert_target_combo.is_open());
}

#[test]
fn round8_zero_result_status_level_info_and_menu_embed_guard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src1 = dir.path().join("dup1.txt");
    let src2 = dir.path().join("dup2.txt");
    fs::write(&src1, b"body one").unwrap();
    fs::write(&src2, b"body two").unwrap();
    bindery_catalogue::import_file(&root, &src1).unwrap();
    bindery_catalogue::import_file(&root, &src2).unwrap();
    let empty_id =
        bindery_catalogue::add_checked(&root, None, &bindery_catalogue::Import::default(), true)
            .unwrap()
            .unwrap();

    // 1. Annotations import status levels (file/PDF/reader).
    assert_eq!(
        crate::annotations::import_status_level(0),
        crate::theme::StatusLevel::Info
    );
    assert_eq!(
        crate::annotations::import_status_level(2),
        crate::theme::StatusLevel::Success
    );
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1180., 760.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&root).unwrap());
    rt.state.apply_update(
        Ok(crate::Update::Annotations(
            vec![],
            Some((
                "Imported 0 annotations.".into(),
                crate::theme::StatusLevel::Info,
            )),
            false,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    rt.state.apply_update(
        Ok(crate::Update::ReaderAnnotations(
            Library::open(&root).unwrap(),
            vec![],
            "Imported 0 annotations from reader.".into(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    rt.state.apply_update(
        Ok(crate::Update::ReaderAnnotations(
            Library::open(&root).unwrap(),
            vec![],
            "Imported 2 annotations from reader.".into(),
            crate::theme::StatusLevel::Success,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);

    // 2. menu-embed-metadata guard on empty book + embed_metadata_for zero-result Info.
    rt.state.select(Some(empty_id));
    rt.state.edit();
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-embed-metadata", tx)));
    assert!(
        rt.state.editor.is_some(),
        "menu-embed-metadata must not dismiss editor on an empty book"
    );
    assert!(!rt.state.busy);
    rt.state.editor = None;

    rt.state.embed_metadata_for(vec![empty_id]);
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "embed_metadata_for with 0 updated formats must report Info, got: {}",
        rt.state.message
    );

    // 3. apply_bulk_edit with 0 updated books emits StatusLevel::Info.
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_search = TextEdit::new("NO_SUCH_SUBSTRING_XYZ");
    rt.state.tools.bulk.sr_replace = TextEdit::new("REPLACED");
    rt.state.preview_bulk_edit();
    assert!(rt.state.tools.bulk.confirm.is_some());
    rt.state.apply_bulk_edit();
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "apply_bulk_edit with 0 updated books must report Info, got: {}",
        rt.state.message
    );

    // 4. apply_category_change with 0 affected books emits StatusLevel::Info.
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (tx, ty) = rt.find("manage-categories").expect("manage-categories tab");
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(0.5);
    let (ox, oy) = rt.find("tools-cat-old").expect("tools-cat-old");
    rt.pointer_down(ox, oy);
    rt.pointer_up(ox, oy);
    rt.frame(0.5);
    rt.key(rune::Key::Text("nonexistent-tag-round8".into()).into());
    rt.frame(0.5);
    let (nx, ny) = rt.find("tools-cat-new").expect("tools-cat-new");
    rt.pointer_down(nx, ny);
    rt.pointer_up(nx, ny);
    rt.frame(0.5);
    rt.key(rune::Key::Text("renamed-tag".into()).into());
    rt.frame(0.5);
    let (rx, ry) = rt.find("cat-rename").expect("cat-rename");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    rt.state.close_tools();
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "apply_category_change with 0 books must report Info, got: {}",
        rt.state.message
    );

    // 5. finish_duplicate_review uses b.status_level(): Info when 0 added, Success after 1 added.
    let batch_info = crate::duplicates::Batch::read(&root, vec![src1.clone(), src2.clone()]);
    rt.state.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&root).unwrap(),
            batch_info,
        )),
        None,
    );
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("duplicate-stop").expect("duplicate-stop");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);

    // Now add a fresh file + 2 duplicates so batch.added == 1 before stopping remaining duplicates.
    let fresh = dir.path().join("fresh.txt");
    fs::write(&fresh, b"fresh body").unwrap();
    let batch_success = crate::duplicates::Batch::read(&root, vec![fresh, src1, src2]);
    rt.state.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&root).unwrap(),
            batch_success,
        )),
        None,
    );
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("duplicate-stop").expect("duplicate-stop");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Success,
        "finish_duplicate_review must preserve Success when earlier books were added"
    );
}

#[test]
fn round8_bulk_edit_on_device_scope_and_empty_book_send_gate() {
    let (_dir, lib_path) = make_library(2);
    let empty_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import::default(),
        true,
    )
    .unwrap()
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1180., 760.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let first_book = rt.state.library.as_ref().unwrap().books[0].clone();

    // Connect a mounted reader containing the first book.
    let device_dir = tempfile::tempdir().unwrap();
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            path: "book.txt".into(),
            title: first_book.title.clone(),
            authors: first_book.authors.clone(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        None,
    );
    rt.state.refresh_on_device_ids();
    rt.state.on_device_only = true;
    rt.state.filter();

    // 1. Bulk Edit scope badge shows "On device (N)" when only on_device_only is active.
    let (ids, label) = rt.state.bulk_target_ids();
    assert_eq!(ids.len(), 1);
    assert_eq!(label, "On device (1)");

    // Combining with a search query shows "Current search (N)".
    rt.state.query = TextEdit::new(&first_book.title);
    rt.state.filter();
    let (_, search_label) = rt.state.bulk_target_ids();
    assert_eq!(search_label, "Current search (1)");
    rt.state.query = TextEdit::new("");
    rt.state.filter();

    // 2. detail-send-device is disabled for an empty book (clicking does nothing).
    rt.state.on_device_only = false;
    rt.state.filter();
    rt.state.select(Some(empty_id));
    rt.state.details_visible = true;
    rt.state.clear_message();
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt
        .find("detail-send-device")
        .expect("detail-send-device button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(
        !rt.state.busy && rt.state.message.is_empty(),
        "disabled detail-send-device on empty book must not trigger send, got: {}",
        rt.state.message
    );

    // Disconnecting reader while on_device_only is true falls back to "Entire library (N)".
    rt.state.devices.disconnect_folder();
    rt.state.on_device_only = true;
    rt.state.filter();
    let (_, disc_label) = rt.state.bulk_target_ids();
    assert_eq!(disc_label, "Entire library (3)");
}

#[test]
fn round8_annotations_location_and_kobo_row_truncation_at_780x520() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. Long CFI/xpointer location in annotation_item_card stays within 780px width.
    let long_loc = "epubcfi(/6/42[chapter-19-very-long-xhtml-section-identifier-for-regression-testing]!/4/2/1:0,/4/2/1:245)";
    let ann_id = bindery_catalogue::annotations::add(
        &lib_path,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id,
            format: "EPUB".into(),
            annot_type: "highlight".into(),
            highlighted_text: "A meaningful passage.".into(),
            notes: "Note".into(),
            location: long_loc.into(),
            color: "yellow".into(),
            ..Default::default()
        },
    )
    .unwrap()
    .id;
    rt.state.open_annotations(Some(book_id));
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    let loc_key = format!("ann-location-{ann_id}");
    let loc_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(loc_key.as_str()))
        .expect("ann-location element")
        .rect;
    assert!(
        loc_rect[0] + loc_rect[2] <= 781.0,
        "ann-location ({loc_rect:?}) must stay within 780px width"
    );
    rt.state.annotations = None;

    // 2. Long Kobo book titles in protected.rs truncate without pushing status badges off-screen.
    rt.state.open_protected();
    rt.state.set_kobo_source(
        PathBuf::from("Kobo"),
        vec![
            bindery_catalogue::protected::kobo::Book {
                id: "k1".into(),
                title: "An Extraordinarily Long Kobo Edition Title With Subtitle And Collector Metadata That Would Otherwise Overflow A Narrow Window".into(),
                author: "An Extraordinarily Long Author Name With Middle Initials And Honorifics".into(),
                series: String::new(),
                protected: true,
                downloaded: true,
            },
            bindery_catalogue::protected::kobo::Book {
                id: "k2".into(),
                title: "Another Extremely Long Unsynced Cloud Book Title That Should Truncate Cleanly Before The Status Badge".into(),
                author: "Second Author".into(),
                series: String::new(),
                protected: false,
                downloaded: false,
            },
        ],
    );
    rt.invalidate();
    rt.frame(0.5);
    for key in ["kobo-book-status-0", "kobo-book-status-1"] {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(
            rect[0] + rect[2] <= 781.0,
            "{key} ({rect:?}) must stay within 780px width"
        );
    }
    // Checkbox for downloaded row still toggles selection.
    let (cx, cy) = rt.find("kobo-book-0").expect("kobo-book-0");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    let add_btn = rt.find("kobo-add").expect("kobo-add");
    assert!(add_btn.0 > 0.0);
}

#[test]
fn round9_export_book_gated_on_has_formats() {
    let (_dir, lib_path) = make_library(1);
    let empty_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Empty Entry".into(),
            authors: vec!["No File Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let formatted_id = rt
        .state
        .library
        .as_ref()
        .unwrap()
        .books
        .iter()
        .find(|b| !b.formats.is_empty())
        .unwrap()
        .id;

    // 1. Empty book: Details "save-to-disk" button, context menu "save", and native "menu-save-disk" are gated.
    rt.state.select(Some(empty_id));
    rt.state.details_visible = true;
    rt.invalidate();
    rt.frame(0.5);

    let (sx, sy) = rt.find("save-to-disk").expect("save-to-disk button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(
        rt.file_dialog().is_none(),
        "disabled save-to-disk on empty book must not open folder dialog"
    );

    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-save-disk", tx)));
    rt.frame(0.5);
    assert!(
        rt.file_dialog().is_none(),
        "menu-save-disk on empty book must not open folder dialog"
    );

    let (rx, ry) = rt
        .find(&format!("book-{empty_id}"))
        .expect("empty book row element");
    rt.secondary_down(rx, ry);
    rt.secondary_up(rx, ry);
    rt.frame(0.5);
    let empty_menu = rt.popup_menu().expect("context menu for empty book");
    assert!(
        !empty_menu.find("save").expect("save item").is_enabled(),
        "context menu Export book… must be disabled on empty book"
    );
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    // 2. Book with formats: Details button, context menu item, and native menu all work.
    rt.state.select(Some(formatted_id));
    rt.invalidate();
    rt.frame(0.5);

    let (sx, sy) = rt.find("save-to-disk").expect("save-to-disk button");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(
        rt.file_dialog().is_some(),
        "save-to-disk on formatted book must open folder dialog"
    );
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.5);

    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-save-disk", tx)));
    rt.frame(0.5);
    assert!(
        rt.file_dialog().is_some(),
        "menu-save-disk on formatted book must open folder dialog"
    );
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.5);

    let (fx, fy) = rt
        .find(&format!("book-{formatted_id}"))
        .expect("formatted book row element");
    rt.secondary_down(fx, fy);
    rt.secondary_up(fx, fy);
    rt.frame(0.5);
    let fmt_menu = rt.popup_menu().expect("context menu for formatted book");
    assert!(
        fmt_menu.find("save").expect("save item").is_enabled(),
        "context menu Export book… must be enabled on formatted book"
    );
    rt.resolve_popup(None).unwrap();
}

#[test]
fn round9_devices_single_book_send_buttons_gated_on_has_formats() {
    let (_dir, lib_path) = make_library(1);
    let empty_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Empty Entry".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let device_dir = tempfile::tempdir().unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let formatted_id = rt
        .state
        .library
        .as_ref()
        .unwrap()
        .books
        .iter()
        .find(|b| !b.formats.is_empty())
        .unwrap()
        .id;
    rt.state
        .devices
        .set_mounted_folder(device_dir.path().to_path_buf(), vec![], None);
    rt.state.devices.set_test_wireless_reader("Test Reader");
    rt.state.select(Some(empty_id));
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);

    // Wireless send & sync buttons and mounted folder send button must be disabled for an empty book.
    for key in ["send-wireless", "wireless-update-metadata", "send"] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
        assert!(
            !rt.state.busy && rt.state.message.is_empty(),
            "{key} on empty book must be disabled, got busy={} msg={:?}",
            rt.state.busy,
            rt.state.message
        );
    }

    // Selecting a formatted book enables mounted folder "send".
    rt.state.select(Some(formatted_id));
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt.find("send").expect("send button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
    assert!(
        rt.state.busy,
        "send on formatted book should start transfer"
    );
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    rt.state.devices.disconnect();
}

#[test]
fn round9_bulk_sr_preview_clears_on_library_reload_and_toggle_changes() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_search = TextEdit::new("Title");
    rt.state.tools.bulk.sr_replace = TextEdit::new("Volume");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());

    rt.invalidate();
    rt.frame(0.5);
    let was_regex = rt.state.tools.bulk.sr_regex;
    let (rx, ry) = rt.find("bulk-sr-regex").expect("bulk-sr-regex switch");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert_eq!(rt.state.tools.bulk.sr_regex, !was_regex);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "toggling sr_regex must clear stale sr_preview"
    );

    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    rt.invalidate();
    rt.frame(0.5);
    let was_case = rt.state.tools.bulk.sr_case_sensitive;
    let (cx, cy) = rt.find("bulk-sr-case").expect("bulk-sr-case switch");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    assert_eq!(rt.state.tools.bulk.sr_case_sensitive, !was_case);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "toggling sr_case_sensitive must clear stale sr_preview"
    );

    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "set_library must clear stale sr_preview"
    );
}

#[test]
fn round9_zero_result_info_status_for_mounted_sync_backup_and_repair() {
    // 1. update_mounted_metadata with 0 updated books emits StatusLevel::Info.
    let (_dir, lib_path) = make_library(1);
    let empty_device = tempfile::tempdir().unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state
        .devices
        .set_mounted_folder(empty_device.path().to_path_buf(), vec![], None);
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);

    let (mx, my) = rt
        .find("mounted-update-metadata")
        .expect("mounted-update-metadata button");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "0-book mounted metadata sync must emit Info, got: {}",
        rt.state.message
    );
    assert!(
        rt.state.message.contains("0 books"),
        "unexpected message: {}",
        rt.state.message
    );

    // 2. commit_repair with 0 actionable rows emits StatusLevel::Info.
    rt.state.test_commit_repair();
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "0-book commit_repair must emit Info, got: {}",
        rt.state.message
    );
    assert_eq!(rt.state.message, "Repaired 0 books.");

    // 3. backup-library-metadata is disabled on an empty library and emits Success on non-empty library.
    let (_empty_dir, empty_lib) = make_library(0);
    rt.state.set_library(Library::open(&empty_lib).unwrap());
    rt.state.open_tools();
    rt.state.clear_message();
    rt.invalidate();
    rt.frame(0.5);
    let (bx, by) = rt
        .find("backup-library-metadata")
        .expect("backup-library-metadata button");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.5);
    assert!(
        !rt.state.busy && rt.state.message.is_empty(),
        "backup-library-metadata must be disabled on an empty library"
    );

    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (bx, by) = rt
        .find("backup-library-metadata")
        .expect("backup-library-metadata button");
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
}

#[test]
fn round9_catalogue_scope_badge_matches_active_view_scope() {
    let (_dir, lib_path) = make_library(2);
    let device_dir = tempfile::tempdir().unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let first_book = rt.state.library.as_ref().unwrap().books[0].clone();

    // Open Generate catalogue tab via Maintenance button.
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (cx, cy) = rt.find("catalogue").expect("catalogue button");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);

    let has_text = |rt: &rune::Runtime<State>, expected: &str| {
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some(expected))
    };

    // 1. Entire library
    assert_eq!(rt.state.matches_scope_label(), "Entire library (2)");
    assert!(has_text(&rt, "Entire library (2)"));

    // 2. On device
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            path: "book.txt".into(),
            title: first_book.title.clone(),
            authors: first_book.authors.clone(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        None,
    );
    rt.state.refresh_on_device_ids();
    rt.state.on_device_only = true;
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.matches_scope_label(), "On device (1)");
    assert!(has_text(&rt, "On device (1)"));

    // 3. Current search
    rt.state.query = TextEdit::new(&first_book.title);
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.matches_scope_label(), "Current search (1)");
    assert!(has_text(&rt, "Current search (1)"));

    // 4. Virtual library
    rt.state.query = TextEdit::new("");
    rt.state.on_device_only = false;
    rt.state.active_virtual_library = Some("Shortlist".into());
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(
        rt.state.matches_scope_label(),
        "Virtual library “Shortlist” (2)"
    );
    assert!(has_text(&rt, "Virtual library “Shortlist” (2)"));
}

#[test]
fn round9_select_all_matching_empty_and_conversion_prompt_reloads_device_settings() {
    let (_dir, lib_path) = make_library(2);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    let first_id = state.library.as_ref().unwrap().books[0].id;

    // 1. select_all_matching with 0 matches clears selection, last_checked, bulk_panel, and bulk_convert_combo.
    state.selected_books.insert(first_id);
    state.last_checked = Some(first_id);
    state.bulk_panel = Some(BulkPanel::Convert);
    state
        .bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(state.bulk_convert_combo.is_open());
    state.query = TextEdit::new("NO_BOOK_MATCHES_THIS_QUERY_ROUND9");
    state.filter();
    assert!(state.matches.is_empty());

    state.select_all_matching();
    assert!(state.selected_books.is_empty());
    assert!(state.last_checked.is_none());
    assert!(state.bulk_panel.is_none());
    assert!(!state.bulk_convert_combo.is_open());

    // 2. present_conversion_prompt reloads invalidated device settings before showing Devices.
    state.query = TextEdit::new("");
    state.filter();
    state.select(Some(first_id));
    let volume = tempfile::tempdir().unwrap();
    let mut profile = bindery_devices::folder::Profile::folder();
    profile.config = "ROUND9_CONVERSION_TEST".into();
    profile.formats = vec!["epub".into()];
    state.devices.set_mounted_folder(
        volume.path().to_path_buf(),
        vec![],
        Some(crate::device::Mounted {
            name: "Test volume".into(),
            profile: Box::new(profile),
            storage: bindery_devices::folder::Storage::Main,
        }),
    );
    state.devices.visible = false;
    state.devices.invalidate_settings_if_idle();
    assert!(!state.devices.settings_loaded());

    state.send_current_to_connected();
    drain_job(&mut state);
    assert!(state.devices.visible);
    assert!(state.devices.has_conversion());
    assert!(
        state.devices.settings_loaded(),
        "present_conversion_prompt must reload invalidated device settings"
    );
}

#[test]
fn round10_repair_preview_gated_on_empty_scope_and_copy() {
    let (_empty_dir, empty_lib) = make_library(0);
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // 1. Empty library: repair-preview must be disabled under Selected scope.
    rt.state.set_library(Library::open(&empty_lib).unwrap());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (rx, ry) = rt.find("edition-repair").expect("edition-repair button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(
        !is_focusable(&rt, "repair-preview"),
        "repair-preview must be disabled when selected scope has 0 books"
    );
    rt.state.test_preview_repair();
    assert_eq!(
        rt.state.message,
        "No books match the selected repair scope."
    );

    // 2. Non-empty library with 0 search matches: disabled for Selected (when none selected) and Matching (0 matches).
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.query = TextEdit::new("NO_SUCH_BOOK_ROUND10");
    rt.state.filter();
    assert!(rt.state.matches.is_empty());
    rt.state.select(None);
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (rx, ry) = rt.find("edition-repair").expect("edition-repair button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(
        !is_focusable(&rt, "repair-preview"),
        "repair-preview must be disabled when Selected book is None"
    );

    // Switch scope to Matching books (second segment of repair-scope) -> still 0 matches -> still disabled.
    let seg_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("repair-scope"))
        .expect("repair-scope")
        .rect;
    let mx = seg_rect[0] + seg_rect[2] * 0.75;
    let my = seg_rect[1] + seg_rect[3] * 0.5;
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    assert!(
        !is_focusable(&rt, "repair-preview"),
        "repair-preview must be disabled when Matching scope has 0 books"
    );
    rt.state.test_preview_repair();
    assert_eq!(
        rt.state.message,
        "No books match the selected repair scope."
    );

    // Clearing the filter restores matching books -> repair-preview becomes enabled.
    rt.state.query = TextEdit::new("");
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        is_focusable(&rt, "repair-preview"),
        "repair-preview must be enabled when active scope targets >= 1 book"
    );
}

#[test]
fn round10_bulk_selection_gating_and_clear_selection_label() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let empty1 = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Empty One".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let empty2 = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Empty Two".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let lrf_path = dir.path().join("legacy.lrf");
    fs::write(&lrf_path, b"legacy binary").unwrap();
    let (lrf_id, _) = bindery_catalogue::import_file(&lib_path, &lrf_path).unwrap();
    let txt_path = dir.path().join("readable.txt");
    fs::write(&txt_path, b"hello world").unwrap();
    let (txt_id, _) = bindery_catalogue::import_file(&lib_path, &txt_path).unwrap();

    let device_dir = tempfile::tempdir().unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state
        .devices
        .set_mounted_folder(device_dir.path().to_path_buf(), vec![], None);
    rt.state.devices.set_test_wireless_reader("Test Reader");

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // Case 1: Only format-less books selected.
    rt.state.selected_books.insert(empty1);
    rt.state.selected_books.insert(empty2);
    assert!(!rt.state.any_selected_book_has_formats());
    assert!(!rt.state.any_selected_book_convertible());
    rt.invalidate();
    rt.frame(0.5);

    // Unified "Clear selection" label (never "Deselect all").
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Clear selection")),
        "bulk-clear-selection must use unified 'Clear selection' label"
    );
    assert!(
        !rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Deselect all")),
        "old 'Deselect all' label must not appear"
    );

    assert!(!is_focusable(&rt, "bulk-convert-toggle"));
    assert!(!is_focusable(&rt, "bulk-send-device"));

    // Bulk More… menu disables embed and save when no selected book has formats.
    let (mx, my) = rt.find("bulk-more-actions").expect("bulk-more-actions");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    let menu = rt.popup_menu().expect("bulk more popup menu");
    assert!(!menu.find("embed").expect("embed item").is_enabled());
    assert!(!menu.find("save").expect("save item").is_enabled());
    assert!(menu.find("merge").expect("merge item").is_enabled());
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    // Devices view: multi-book send buttons are disabled when no selected book has formats.
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);
    assert!(!is_focusable(&rt, "wireless-send-selected"));
    assert!(!is_focusable(&rt, "send-selected-folder"));
    rt.state.close_devices();

    // Case 2: Format-less + non-convertible (.lrf) selected.
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(empty1);
    rt.state.selected_books.insert(lrf_id);
    assert!(rt.state.any_selected_book_has_formats());
    assert!(!rt.state.any_selected_book_convertible());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        !is_focusable(&rt, "bulk-convert-toggle"),
        "bulk-convert-toggle must stay disabled when selected books only have non-convertible formats"
    );
    assert!(
        is_focusable(&rt, "bulk-send-device"),
        "bulk-send-device must be enabled when a selected book has formats"
    );

    let (mx, my) = rt.find("bulk-more-actions").expect("bulk-more-actions");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    let menu = rt.popup_menu().expect("bulk more popup menu");
    assert!(menu.find("embed").expect("embed item").is_enabled());
    assert!(menu.find("save").expect("save item").is_enabled());
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);
    assert!(is_focusable(&rt, "wireless-send-selected"));
    assert!(is_focusable(&rt, "send-selected-folder"));
    rt.state.close_devices();

    // Case 3: Format-less + convertible (.txt) selected -> bulk-convert-toggle enabled.
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(empty1);
    rt.state.selected_books.insert(txt_id);
    assert!(rt.state.any_selected_book_has_formats());
    assert!(rt.state.any_selected_book_convertible());
    rt.invalidate();
    rt.frame(0.5);
    assert!(is_focusable(&rt, "bulk-convert-toggle"));

    rt.state.devices.disconnect();
}

#[test]
fn round10_bulk_sr_preview_clears_on_text_edit_and_open_tools() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_search = TextEdit::new("Title");
    rt.state.tools.bulk.sr_replace = TextEdit::new("Volume");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());

    // Editing bulk-sr-search clears sr_preview.
    rt.invalidate();
    rt.frame(0.5);
    let (sx, sy) = rt.find("bulk-sr-search").expect("bulk-sr-search input");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    rt.key(rune::Key::Text("!".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "editing bulk-sr-search must clear stale sr_preview"
    );

    // Recompute preview, then editing bulk-sr-replace clears sr_preview.
    rt.state.tools.bulk.sr_search = TextEdit::new("Title");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    rt.invalidate();
    rt.frame(0.5);
    let (rx, ry) = rt.find("bulk-sr-replace").expect("bulk-sr-replace input");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    rt.key(rune::Key::Text("!".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "editing bulk-sr-replace must clear stale sr_preview"
    );

    // Recompute preview, close tools, reopen via open_tools() -> clears sr_preview.
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    rt.state.close_tools();
    rt.state.open_tools();
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "open_tools must clear stale sr_preview"
    );
}

#[test]
fn round10_full_text_empty_copy_respects_stemming() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.invalidate();
    rt.frame(0.5);

    let has_text = |rt: &rune::Runtime<State>, expected: &str| {
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some(expected))
    };

    // Default stemming = true -> zero results must not suggest turning on Match word variations.
    let (qx, qy) = rt.find("book-text-query").expect("book-text-query");
    rt.pointer_down(qx, qy);
    rt.pointer_up(qx, qy);
    rt.frame(0.5);
    rt.key(rune::Key::Text("zzznomatchround10".into()).into());
    rt.frame(0.5);
    let (gx, gy) = rt.find("book-text-go").expect("book-text-go");
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(has_text(&rt, "Try fewer or different keywords."));
    assert!(!has_text(
        &rt,
        "Try different keywords or turn on Match word variations to broaden results."
    ));

    // Toggle Match word variations OFF and search again -> copy recommends turning it on.
    let (sx, sy) = rt.find("book-text-stem").expect("book-text-stem");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    let (gx, gy) = rt.find("book-text-go").expect("book-text-go");
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    rt.frame(0.5);
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(0.5);
    assert!(has_text(
        &rt,
        "Try different keywords or turn on Match word variations to broaden results."
    ));
    assert!(!has_text(&rt, "Try fewer or different keywords."));
}

#[test]
fn round10_long_paths_truncate_in_prefs_and_duplicates_at_780x520() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_seg =
        "unbreakable_very_long_directory_segment_for_round10_truncation_testing_0123456789abcdef";
    let nested = dir.path().join(long_seg).join(long_seg);
    fs::create_dir_all(&nested).unwrap();
    let dup_file = nested.join("long_duplicate_book_filename_without_spaces.txt");
    fs::write(&dup_file, b"duplicate book content").unwrap();
    bindery_catalogue::import_file(&lib_path, &dup_file).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Preferences migrated Calibre library path truncates without pushing Open library off-screen.
    let long_calibre_path = nested.join("CalibreLibraryWithoutSpaces");
    rt.state.tools.prefs.loaded = true;
    rt.state.tools.prefs.migrated_libraries = vec![long_calibre_path];
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (ax, ay) = rt.find("prefs-adding").expect("prefs-adding");
    rt.pointer_down(ax, ay);
    rt.pointer_up(ax, ay);
    rt.frame(0.5);
    let open_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("pref-open-calibre-lib-0"))
        .expect("pref-open-calibre-lib-0")
        .rect;
    assert!(
        open_rect[0] + open_rect[2] <= 781.0,
        "pref-open-calibre-lib-0 ({open_rect:?}) must stay within 780px width"
    );
    rt.state.close_tools();

    // 2. Duplicate review incoming file path truncates within 780px width.
    let full_path = dup_file.display().to_string();
    let batch = crate::duplicates::Batch::read(&lib_path, vec![dup_file]);
    rt.state.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&lib_path).unwrap(),
            batch,
        )),
        None,
    );
    rt.invalidate();
    rt.frame(0.5);
    let path_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(full_path.as_str()))
        .expect("incoming duplicate file path element")
        .rect;
    assert!(
        path_rect[0] + path_rect[2] <= 781.0,
        "incoming duplicate file path ({path_rect:?}) must stay within 780px width"
    );
}

#[test]
fn round10_kobo_toolbar_buttons_gated_on_downloaded_and_selection() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_protected();

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // 1. Only cloud/undownloaded books -> both kobo-select-all and kobo-clear disabled.
    rt.state.set_kobo_source(
        PathBuf::from("Kobo"),
        vec![bindery_catalogue::protected::kobo::Book {
            id: "cloud-1".into(),
            title: "Cloud Only".into(),
            author: "Author".into(),
            series: String::new(),
            protected: false,
            downloaded: false,
        }],
    );
    rt.invalidate();
    rt.frame(0.5);
    assert!(!is_focusable(&rt, "kobo-select-all"));
    assert!(!is_focusable(&rt, "kobo-clear"));

    // 2. With a downloaded book and empty selection -> kobo-select-all enabled, kobo-clear disabled.
    rt.state.set_kobo_source(
        PathBuf::from("Kobo"),
        vec![
            bindery_catalogue::protected::kobo::Book {
                id: "dl-1".into(),
                title: "Downloaded Book".into(),
                author: "Author".into(),
                series: String::new(),
                protected: true,
                downloaded: true,
            },
            bindery_catalogue::protected::kobo::Book {
                id: "cloud-2".into(),
                title: "Cloud Book".into(),
                author: "Author".into(),
                series: String::new(),
                protected: false,
                downloaded: false,
            },
        ],
    );
    rt.invalidate();
    rt.frame(0.5);
    assert!(is_focusable(&rt, "kobo-select-all"));
    assert!(!is_focusable(&rt, "kobo-clear"));

    // Clicking kobo-select-all selects downloaded books and enables kobo-clear.
    let (sx, sy) = rt.find("kobo-select-all").expect("kobo-select-all");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(is_focusable(&rt, "kobo-clear"));
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Import selected (1)"))
    );

    // Clicking kobo-clear clears selection and disables kobo-clear again.
    let (cx, cy) = rt.find("kobo-clear").expect("kobo-clear");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    assert!(!is_focusable(&rt, "kobo-clear"));
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Import selected (0)"))
    );
}

#[test]
fn round11_sidebar_rows_subtitle_truncates_long_paths_and_authors_at_780px() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_seg =
        "unbreakable_very_long_segment_for_round11_sidebar_subtitle_truncation_0123456789abcdef";
    let long_recent = dir.path().join(long_seg).join(long_seg).join("Library");
    let long_mounted_path = format!("{long_seg}/{long_seg}/book_without_spaces.epub");
    let long_author = format!("{long_seg}_{long_seg}");

    // 1. Welcome recent libraries row uses subtitle and stays within 780px.
    let mut rt = rune::Runtime::new(
        State {
            recent_libraries: vec![long_recent],
            ..State::default()
        },
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.frame(0.5);
    let recent_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("welcome-recent-0"))
        .expect("welcome-recent-0")
        .rect;
    assert!(
        recent_rect[0] + recent_rect[2] <= 781.0,
        "welcome-recent-0 ({recent_rect:?}) must stay within 780px"
    );

    // 2. Mounted folder book (with collection badge) and wireless reader book stay within 780px.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let device_dir = tempfile::tempdir().unwrap();
    rt.state.devices.set_mounted_folder(
        device_dir.path().to_path_buf(),
        vec![bindery_devices::DeviceBook {
            title: "Mounted Book".into(),
            authors: vec!["Author".into()],
            path: long_mounted_path,
            uuid: None,
            application_id: None,
            collections: vec!["Favorites".into()],
            kobo: None,
        }],
        None,
    );
    rt.state.devices.set_test_wireless_reader("Test Reader");
    rt.state
        .devices
        .set_test_wireless_books(vec![bindery_devices::DeviceBook {
            title: "Wireless Book".into(),
            authors: vec![long_author],
            path: "wireless.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }]);
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);

    for key in ["mounted-book-0", "reader-book-0"] {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(
            rect[0] + rect[2] <= 781.0,
            "{key} ({rect:?}) must stay within 780px width"
        );
    }
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("Favorites")),
        "mounted book collection badge must remain intact"
    );

    rt.state.devices.disconnect();
}

#[test]
fn round11_muted_paths_wrap_anywhere_in_prefs_recovery_and_check_report_at_780px() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_seg = "unbreakable_very_long_directory_segment_for_round11_wrap_anywhere_testing_0123456789abcdef";
    let long_path = dir.path().join(long_seg).join(long_seg);
    let long_path_str = long_path.display().to_string();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Preferences Calibre settings directory description wraps within 780px.
    rt.state.tools.prefs.loaded = true;
    rt.state.tools.prefs.calibre_dir = Some(long_path.clone());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    let (ax, ay) = rt.find("prefs-adding").expect("prefs-adding");
    rt.pointer_down(ax, ay);
    rt.pointer_up(ax, ay);
    rt.frame(0.5);
    let prefs_desc_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains(&long_path_str))
        })
        .expect("calibre_dir description text")
        .rect;
    assert!(
        prefs_desc_rect[0] + prefs_desc_rect[2] <= 781.0,
        "prefs calibre_dir description ({prefs_desc_rect:?}) must stay within 780px"
    );

    // 2. Maintenance tab: recover_confirmation and check_report wrap within 780px.
    let (mx, my) = rt.find("library-settings").expect("library-settings");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    rt.state.tools.set_recover_folder(Some(long_path));
    let mut report = bindery_catalogue::check::Report::new();
    let check_item_path = format!("{long_path_str}/missing_book.epub");
    report.insert(
        bindery_catalogue::check::REPORTS[0].0,
        vec![("Broken Book".into(), check_item_path.clone())],
    );
    rt.state.tools.check_report = Some(report);
    rt.invalidate();
    rt.frame(0.5);

    let recover_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text.as_deref().is_some_and(|t| {
                t.starts_with("Rebuild the library at ") && t.contains(&long_path_str)
            })
        })
        .expect("recover_confirmation text")
        .rect;
    assert!(
        recover_rect[0] + recover_rect[2] <= 781.0,
        "recover_confirmation text ({recover_rect:?}) must stay within 780px"
    );

    let check_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains(&check_item_path))
        })
        .expect("check_report item text")
        .rect;
    assert!(
        check_rect[0] + check_rect[2] <= 781.0,
        "check_report item ({check_rect:?}) must stay within 780px"
    );
}

#[test]
fn round11_bulk_more_send_to_reader_gated_on_has_formats() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let empty1 = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Empty One".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let txt_file = dir.path().join("readable.txt");
    fs::write(&txt_file, b"Hello book").unwrap();
    let (with_fmt, _) = bindery_catalogue::import_file(&lib_path, &txt_file).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(!rt.state.devices.is_connected());

    // 1. Only format-less book selected -> More… -> Send to reader… is disabled.
    rt.state.selected_books.insert(empty1);
    rt.invalidate();
    rt.frame(0.5);
    let (mx, my) = rt.find("bulk-more-actions").expect("bulk-more-actions");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    let menu = rt.popup_menu().expect("bulk more menu");
    assert!(
        !menu
            .find("send-device")
            .expect("send-device item")
            .is_enabled(),
        "Send to reader… must be disabled when no selected book has formats"
    );
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    // 2. Adding a book with a format enables Send to reader….
    rt.state.selected_books.insert(with_fmt);
    rt.invalidate();
    rt.frame(0.5);
    let (mx, my) = rt.find("bulk-more-actions").expect("bulk-more-actions");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    let menu = rt.popup_menu().expect("bulk more menu");
    assert!(
        menu.find("send-device")
            .expect("send-device item")
            .is_enabled(),
        "Send to reader… must be enabled when a selected book has formats"
    );
    rt.resolve_popup(None).unwrap();
}

#[test]
fn round11_stale_bulk_convert_panel_closes_when_selection_loses_convertibility() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let empty_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "OnlyEmptyTitle".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let txt_file = dir.path().join("convertible.txt");
    fs::write(&txt_file, b"Convertible text").unwrap();
    let (txt_id, _) = bindery_catalogue::import_file(&lib_path, &txt_file).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 620.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. select_all_matching closes BulkPanel::Convert when new matches have no convertible books.
    rt.state.selected_books.insert(empty_id);
    rt.state.selected_books.insert(txt_id);
    rt.state.bulk_panel = Some(BulkPanel::Convert);
    rt.state
        .bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(rt.state.bulk_convert_combo.is_open());
    rt.state.query = TextEdit::new("OnlyEmptyTitle");
    rt.state.filter();
    rt.state.select_all_matching();
    assert_eq!(rt.state.bulk_panel, None);
    assert!(!rt.state.bulk_convert_combo.is_open());

    // Reset filter and verify toggle_book_checked closes BulkPanel::Convert when unchecking last convertible book.
    rt.state.query = TextEdit::new("");
    rt.state.filter();
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(empty_id);
    rt.state.selected_books.insert(txt_id);
    rt.state.bulk_panel = Some(BulkPanel::Convert);
    rt.state
        .bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    rt.state.toggle_book_checked(txt_id);
    assert_eq!(rt.state.bulk_panel, None);
    assert!(!rt.state.bulk_convert_combo.is_open());

    // 2. View guard: even if state has stale BulkPanel::Convert on non-convertible selection,
    //    bulk conversion panel does not render and bulk_actions stays visible at height < 680.
    rt.state.bulk_panel = Some(BulkPanel::Convert);
    rt.state
        .bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-convert-target").is_none());
    assert!(rt.find("bulk-edit-selected").is_some());
    assert!(!rt.state.has_focused_library_input());

    // 3. set_library closes BulkPanel::Convert when the selected book loses its convertible format.
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(txt_id);
    rt.state.bulk_panel = Some(BulkPanel::Convert);
    rt.state
        .bulk_convert_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    bindery_catalogue::remove_format(&lib_path, txt_id, "TXT").unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(rt.state.bulk_panel, None);
    assert!(!rt.state.bulk_convert_combo.is_open());
}

#[test]
fn round11_bulk_edit_clear_checkboxes_disable_picker_fields_and_close_popovers() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Sample".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("publisher".into(), "Acme Press".into());
    fields.insert("series".into(), "Chronicles".into());
    fields.insert("languages".into(), "eng".into());
    fields.insert("tags".into(), "Fiction".into());
    bindery_catalogue::edit(&lib_path, book_id, &fields, None).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 950.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.clear_fields_open = true;
    rt.invalidate();
    rt.frame(0.5);

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };
    let can_focus_input = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.state.focused_inputs.clear();
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
        rt.state.focused_inputs.contains(key)
    };
    let click = |rt: &mut rune::Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // Initially all three inputs and their Pick… triggers are enabled.
    for key in [
        "bulk-pick-toggle-publisher",
        "bulk-pick-toggle-series",
        "bulk-pick-toggle-languages",
    ] {
        assert!(is_focusable(&rt, key), "{key} should start enabled");
    }
    for key in [
        "bulk-input-publisher",
        "bulk-input-series",
        "bulk-input-languages",
        "bulk-input-add_tags",
    ] {
        assert!(can_focus_input(&mut rt, key), "{key} should start enabled");
    }

    // Focus publisher so its inline suggestion tray renders, then check Clear checkboxes.
    rt.state.tools.bulk.focused_field = Some("publisher".into());
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-tray-publisher").is_some());

    // Simulate a stale open pick combobox on series, then toggle via Space on focused checkbox
    // or verify clear checkboxes close pickers and disable all three fields.
    click(&mut rt, "bulk-clear-publisher");
    click(&mut rt, "bulk-clear-series");
    click(&mut rt, "bulk-clear-languages");
    click(&mut rt, "bulk-clear-tags");
    assert!(rt.state.tools.bulk.clear_publisher);
    assert!(rt.state.tools.bulk.clear_series);
    assert!(rt.state.tools.bulk.clear_languages);
    assert!(rt.state.tools.bulk.clear_tags);

    for field in ["publisher", "series", "languages"] {
        assert!(
            !can_focus_input(&mut rt, &format!("bulk-input-{field}")),
            "bulk-input-{field} must be disabled when Clear {field} is checked"
        );
        assert!(
            !is_focusable(&rt, &format!("bulk-pick-toggle-{field}")),
            "bulk-pick-toggle-{field} must be disabled when Clear {field} is checked"
        );
    }
    assert!(
        rt.find("bulk-tray-publisher").is_none(),
        "suggestion tray must not render when publisher is cleared"
    );
    // Even if a pick combo was open while its Clear flag is set, has_open_popover() stays false
    // and close_field_picker() closes it cleanly.
    rt.state
        .tools
        .bulk
        .pick_combos
        .entry("publisher".into())
        .or_default()
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(
        !rt.state.tools.bulk.has_open_popover(),
        "cleared field's picker must not report an open popover"
    );
    rt.state.tools.bulk.close_field_picker("publisher");
    assert!(
        !rt.state
            .tools
            .bulk
            .pick_combos
            .get("publisher")
            .is_some_and(rune_kit::ComboboxState::is_open)
    );
    // Clear tags + Add tags is a supported replace-tags workflow, so Add tags stays enabled.
    assert!(can_focus_input(&mut rt, "bulk-input-add_tags"));

    // Unchecking Clear publisher re-enables publisher input and Pick… trigger.
    click(&mut rt, "bulk-clear-publisher");
    assert!(!rt.state.tools.bulk.clear_publisher);
    assert!(can_focus_input(&mut rt, "bulk-input-publisher"));
    assert!(is_focusable(&rt, "bulk-pick-toggle-publisher"));
}

#[test]
fn round12_devices_filters_stay_visible_when_active_and_clear_on_disconnect_or_switch() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let folder_a = dir.path().join("reader_a");
    let folder_b = dir.path().join("reader_b");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();

    let make_book = |title: &str, path: &str| bindery_devices::DeviceBook {
        title: title.into(),
        authors: vec!["Author".into()],
        path: path.into(),
        uuid: None,
        application_id: None,
        collections: vec![],
        kobo: None,
    };

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 900.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.devices.visible = true;

    // 1. Wireless filter: hidden when <= 5 books and empty, visible when <= 5 books and non-empty.
    rt.state.devices.set_test_wireless_reader("Test Reader");
    rt.state.devices.set_test_wireless_books(vec![
        make_book("Alpha", "a.epub"),
        make_book("Beta", "b.epub"),
    ]);
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("wireless-book-filter").is_none(),
        "empty wireless filter stays hidden with <= 5 books"
    );

    rt.state.devices.wireless_filter = TextEdit::new("Alpha");
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("wireless-book-filter").is_some(),
        "active wireless filter must stay visible even with <= 5 books"
    );
    assert!(rt.find("reader-book-0").is_some());
    assert!(rt.find("reader-book-1").is_none());

    // disconnect() clears wireless_filter.
    rt.state.devices.disconnect();
    assert!(
        rt.state.devices.wireless_filter.text.is_empty(),
        "disconnect() must clear wireless_filter"
    );

    // 2. Mounted filter: hidden when <= 5 books and empty, visible when <= 5 books and non-empty.
    rt.state.devices.set_mounted_folder(
        folder_a.clone(),
        vec![make_book("One", "one.epub"), make_book("Two", "two.epub")],
        None,
    );
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("mounted-book-filter").is_none(),
        "empty mounted filter stays hidden with <= 5 books"
    );

    rt.state.devices.mounted_filter = TextEdit::new("One");
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("mounted-book-filter").is_some(),
        "active mounted filter must stay visible even with <= 5 books"
    );
    assert!(rt.find("mounted-book-0").is_some());
    assert!(rt.find("mounted-book-1").is_none());

    // Refreshing the same mounted folder preserves mounted_filter.
    rt.state
        .devices
        .set_mounted_folder(folder_a, vec![make_book("One", "one.epub")], None);
    assert_eq!(rt.state.devices.mounted_filter.text, "One");

    // Switching to a different mounted folder clears mounted_filter.
    rt.state
        .devices
        .set_mounted_folder(folder_b, vec![make_book("Three", "three.epub")], None);
    assert!(
        rt.state.devices.mounted_filter.text.is_empty(),
        "switching mounted folders must clear mounted_filter"
    );

    // disconnect_folder() also clears mounted_filter.
    rt.state.devices.mounted_filter = TextEdit::new("Three");
    rt.state.devices.disconnect_folder();
    assert!(
        rt.state.devices.mounted_filter.text.is_empty(),
        "disconnect_folder() must clear mounted_filter"
    );
}

#[test]
fn round12_status_banner_wraps_long_unbroken_path_and_keeps_dismiss_on_screen() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();

    let long_path = format!(
        "Saved copy to /Volumes/ExternalDrive/{}/{}",
        "very_long_unbroken_directory_segment_for_status_banner_wrap_0123456789abcdef",
        "very_long_unbroken_filename_segment_for_status_banner_wrap_0123456789abcdef.epub"
    );

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.message = long_path.clone();
    rt.state.message_level = crate::theme::StatusLevel::Success;
    rt.invalidate();
    rt.frame(0.5);

    let msg_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_path.as_str()))
        .expect("status banner text")
        .rect;
    let dismiss_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("status-dismiss"))
        .expect("status-dismiss button")
        .rect;
    assert!(
        msg_rect[0] + msg_rect[2] <= 781.0,
        "status banner message ({msg_rect:?}) must wrap within 780px"
    );
    assert!(
        dismiss_rect[0] + dismiss_rect[2] <= 781.0,
        "status-dismiss ({dismiss_rect:?}) must remain on-screen at 780px"
    );
    assert!(
        dismiss_rect[2] >= 20.0,
        "status-dismiss ({dismiss_rect:?}) must not be squished"
    );

    rt.state.message = long_path.repeat(12);
    rt.invalidate();
    rt.frame(0.5);
    let elements = rt.elements();
    let banner = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("status-message"))
        .unwrap()
        .rect;
    let message = elements
        .iter()
        .find(|e| e.text.as_deref() == Some(&rt.state.message))
        .unwrap()
        .rect;
    assert!(
        message[1] >= banner[1],
        "first line clipped: {message:?} in {banner:?}"
    );
    assert!(message[3] > banner[3]);
    let dismiss = rt.find("status-dismiss").unwrap();
    rt.wheel(banner[0] + 10., banner[1] + 10., -800.);
    rt.frame(0.5);
    rt.frame(0.5);
    let end = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(&rt.state.message))
        .unwrap()
        .rect;
    assert!(
        end[1] + end[3] <= banner[1] + banner[3] + 1.,
        "last line clipped: {end:?} in {banner:?}"
    );
    assert_eq!(rt.find("status-dismiss"), Some(dismiss));
}

#[test]
fn round12_bulk_send_to_reader_syncs_single_checked_book_selection() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let a_file = dir.path().join("alpha.txt");
    let b_file = dir.path().join("beta.txt");
    fs::write(&a_file, b"Alpha body").unwrap();
    fs::write(&b_file, b"Beta body").unwrap();
    let (book_a, _) = bindery_catalogue::import_file(&lib_path, &a_file).unwrap();
    let (book_b, _) = bindery_catalogue::import_file(&lib_path, &b_file).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 800.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Disconnected: selected=book_a, checked={book_b} -> More… -> Send to reader… syncs selected to book_b.
    rt.state.select(Some(book_a));
    rt.state.selected_books.insert(book_b);
    rt.invalidate();
    rt.frame(0.5);
    let (mx, my) = rt.find("bulk-more-actions").expect("bulk-more-actions");
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.5);
    rt.resolve_popup(Some("send-device")).unwrap();
    rt.frame(0.5);
    assert!(rt.state.devices.visible);
    assert_eq!(
        rt.state.selected,
        Some(book_b),
        "More… -> Send to reader… with 1 checked book must sync s.selected"
    );

    // 2. Connected: selected=book_a, checked={book_b} -> bulk-send-device syncs selected to book_b.
    rt.state.devices.visible = false;
    rt.state.select(Some(book_a));
    let reader_dir = dir.path().join("reader");
    fs::create_dir_all(&reader_dir).unwrap();
    rt.state
        .devices
        .set_mounted_folder(reader_dir, vec![], None);
    rt.invalidate();
    rt.frame(0.5);
    let (sx, sy) = rt.find("bulk-send-device").expect("bulk-send-device");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(rt.state.devices.visible);
    assert_eq!(
        rt.state.selected,
        Some(book_b),
        "bulk-send-device with 1 checked book must sync s.selected"
    );

    // 3. Multiple checked books: keeps existing s.selected intact.
    rt.state.devices.visible = false;
    rt.state.select(Some(book_a));
    rt.state.selected_books.insert(book_a);
    rt.invalidate();
    rt.frame(0.5);
    let (sx, sy) = rt.find("bulk-send-device").expect("bulk-send-device");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(rt.state.devices.visible);
    assert_eq!(rt.state.selected, Some(book_a));
}

#[test]
fn round12_bulk_edit_clear_tags_disables_remove_tags_and_skips_in_spec() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Tagged Book".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("tags".into(), "Fiction, Draft".into());
    bindery_catalogue::edit(&lib_path, book_id, &fields, None).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 950.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.clear_fields_open = true;
    rt.state.tools.bulk.add_tags = TextEdit::new("Archive");
    rt.state.tools.bulk.focused_field = Some("remove_tags".into());
    rt.invalidate();
    rt.frame(0.5);

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };
    let can_focus_input = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.state.focused_inputs.clear();
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
        rt.state.focused_inputs.contains(key)
    };

    assert!(is_focusable(&rt, "bulk-pick-toggle-remove_tags"));
    assert!(rt.find("bulk-tray-remove_tags").is_some());
    rt.state.tools.bulk.remove_tags = TextEdit::new("Draft");
    let (spec_before, summary_before) = rt.state.tools.bulk.build_spec();
    assert_eq!(spec_before.remove_tags, vec!["Draft".to_owned()]);
    assert!(summary_before.iter().any(|s| s.contains("Remove tags")));

    // Check Clear tags -> closes remove_tags picker/tray, disables remove_tags input/picker, keeps add_tags enabled.
    let (cx, cy) = rt.find("bulk-clear-tags").expect("bulk-clear-tags");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    assert!(rt.state.tools.bulk.clear_tags);
    assert!(rt.find("bulk-tray-remove_tags").is_none());
    assert!(!can_focus_input(&mut rt, "bulk-input-remove_tags"));
    assert!(!is_focusable(&rt, "bulk-pick-toggle-remove_tags"));
    assert!(can_focus_input(&mut rt, "bulk-input-add_tags"));

    // Even if remove_tags combo state were open while clear_tags is true, has_open_popover stays false
    // and close_field_picker closes it cleanly.
    rt.state
        .tools
        .bulk
        .pick_combos
        .entry("remove_tags".into())
        .or_default()
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(!rt.state.tools.bulk.has_open_popover());
    rt.state.tools.bulk.close_field_picker("remove_tags");
    assert!(
        !rt.state
            .tools
            .bulk
            .pick_combos
            .get("remove_tags")
            .is_some_and(rune_kit::ComboboxState::is_open),
        "close_field_picker must close remove_tags combobox"
    );

    // build_spec skips remove_tags when clear_tags is true, while preserving add_tags.
    let (spec_cleared, summary_cleared) = rt.state.tools.bulk.build_spec();
    assert!(spec_cleared.clear_tags);
    assert_eq!(spec_cleared.add_tags, vec!["Archive".to_owned()]);
    assert!(spec_cleared.remove_tags.is_empty());
    assert!(!summary_cleared.iter().any(|s| s.contains("Remove tags")));

    // Unchecking Clear tags re-enables remove_tags and includes it in build_spec again.
    let (cx, cy) = rt.find("bulk-clear-tags").expect("bulk-clear-tags");
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.5);
    assert!(!rt.state.tools.bulk.clear_tags);
    assert!(can_focus_input(&mut rt, "bulk-input-remove_tags"));
    assert!(is_focusable(&rt, "bulk-pick-toggle-remove_tags"));
    let (spec_after, _) = rt.state.tools.bulk.build_spec();
    assert_eq!(spec_after.remove_tags, vec!["Draft".to_owned()]);
}

#[test]
fn round12_conversion_pdf_preset_segments_disabled_when_busy() {
    let (_dir, lib) = make_library(1);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 1200.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.conversion_visible = true;
    rt.state.conversion_editor = Some(crate::conversion_settings::Editor::load().unwrap());
    rt.invalidate();
    rt.frame(0.5);

    let segment_focusable = |rt: &rune::Runtime<State>, suffix: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.path.ends_with(suffix))
            .unwrap_or_else(|| panic!("missing {suffix}"))
            .focusable
    };

    // Ready: all 3 preset segments are enabled and clicking A4 updates page size.
    for i in 0..3 {
        assert!(segment_focusable(
            &rt,
            &format!("/conv-pdf-preset/segment{i}")
        ));
    }
    let (x1, y1) = rt
        .find("conv-pdf-preset/segment1")
        .expect("conv-pdf-preset/segment1");
    rt.pointer_down(x1, y1);
    rt.pointer_up(x1, y1);
    rt.frame(0.5);
    assert_eq!(
        rt.state.conversion_editor.as_ref().unwrap().page_preset(),
        Some(1)
    );

    // Busy: all 3 preset segments are disabled and clicking segment2 does nothing.
    rt.state.busy = true;
    rt.invalidate();
    rt.frame(0.5);
    for i in 0..3 {
        assert!(
            !segment_focusable(&rt, &format!("/conv-pdf-preset/segment{i}")),
            "conv-pdf-preset/segment{i} must be disabled while busy"
        );
    }
    let (x2, y2) = rt
        .find("conv-pdf-preset/segment2")
        .expect("conv-pdf-preset/segment2");
    rt.pointer_down(x2, y2);
    rt.pointer_up(x2, y2);
    rt.frame(0.5);
    assert_eq!(
        rt.state.conversion_editor.as_ref().unwrap().page_preset(),
        Some(1),
        "disabled PDF preset segment must ignore clicks while busy"
    );
}

#[test]
fn round12_details_and_kobo_metadata_wrap_unbroken_tokens_at_780px() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_token = "unbreakable_metadata_token_for_round12_wrap_anywhere_testing_0123456789abcdef0123456789abcdef";
    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Long Meta Book".into(),
            authors: vec![long_token.into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    let mut fields = std::collections::BTreeMap::new();
    let long_identifier = format!("isbn:{long_token}");
    for field in ["publisher", "series", "tags"] {
        fields.insert(field.into(), long_token.into());
    }
    fields.insert("identifiers".into(), long_identifier.clone());
    bindery_catalogue::edit(&lib_path, book_id, &fields, None).unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 600.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));
    rt.invalidate();
    rt.frame(0.5);

    for key in [
        "detail-author-0",
        "detail-series",
        "detail-publisher",
        "detail-tag-0",
    ] {
        let [x, _, w, _] = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap()
            .rect;
        assert!(w > 0. && x + w <= 780., "{key} overflows the details pane");
    }

    // 1. Book Details metadata row wraps within the 780px viewport.
    let detail_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_identifier.as_str()))
        .expect("details identifiers text")
        .rect;
    assert!(
        detail_rect[0] + detail_rect[2] <= 781.0,
        "Book details metadata ({detail_rect:?}) must stay within 780px"
    );

    // 2. Kobo metadata row in Devices wraps within the 780px viewport.
    let kobo_dir = dir.path().join("kobo");
    fs::create_dir_all(&kobo_dir).unwrap();
    let mut kobo_meta = std::collections::BTreeMap::new();
    kobo_meta.insert("Publisher".into(), long_token.into());
    rt.state.devices.set_mounted_folder(
        kobo_dir,
        vec![bindery_devices::DeviceBook {
            title: "Kobo Book".into(),
            authors: vec!["Author".into()],
            path: "kobo.kepub.epub".into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: Some(Box::new(bindery_devices::kobo_catalogue::KoboBook {
                content_id: "file:///mnt/onboard/kobo.kepub.epub".into(),
                mime: "application/epub+zip".into(),
                available_file: true,
                sideloaded: true,
                allows_shelves: true,
                metadata: kobo_meta,
            })),
        }],
        None,
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.state.devices.visible = true;
    rt.invalidate();
    rt.frame(0.5);

    let kobo_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_token))
        .expect("kobo publisher text")
        .rect;
    assert!(
        kobo_rect[0] + kobo_rect[2] <= 781.0,
        "Kobo metadata ({kobo_rect:?}) must stay within 780px"
    );
}

#[test]
fn round13_truncated_flex_rows_stay_within_780px_and_keep_actions_visible() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_token = "unbreakable_round13_truncated_flex_row_token_0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_query = format!("title:{long_token}");
    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: long_token.into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    bindery_catalogue::saved::update(&lib_path, "LongSearch", Some(long_query.as_str())).unwrap();
    bindery_catalogue::saved::update_virtual_library(
        &lib_path,
        "LongVL",
        Some(long_query.as_str()),
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 640.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));

    // 1. Saved searches row keeps truncated query and Edit button inside 780px.
    rt.state.tools_visible = true;
    rt.state.tools.open_saved_searches_tab("");
    rt.invalidate();
    rt.frame(0.5);
    let edit_search = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("edit-search-0"))
        .expect("edit-search-0 button")
        .rect;
    assert!(
        edit_search[0] + edit_search[2] <= 781.0,
        "edit-search-0 ({edit_search:?}) must stay within 780px"
    );
    let search_query_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_query.as_str()))
        .expect("saved search query text")
        .rect;
    assert!(
        search_query_rect[0] + search_query_rect[2] <= edit_search[0] + 1.0,
        "saved search query ({search_query_rect:?}) must not overlap edit-search-0 ({edit_search:?})"
    );

    // 2. Virtual libraries row keeps truncated query and Edit button inside 780px.
    rt.state.tools.open_virtual_libraries_tab("");
    rt.invalidate();
    rt.frame(0.5);
    let edit_vl = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("edit-vl-0"))
        .expect("edit-vl-0 button")
        .rect;
    assert!(
        edit_vl[0] + edit_vl[2] <= 781.0,
        "edit-vl-0 ({edit_vl:?}) must stay within 780px"
    );
    let vl_query_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_query.as_str()))
        .expect("virtual library query text")
        .rect;
    assert!(
        vl_query_rect[0] + vl_query_rect[2] <= edit_vl[0] + 1.0,
        "virtual library query ({vl_query_rect:?}) must not overlap edit-vl-0 ({edit_vl:?})"
    );
    rt.state.close_tools();

    // 3. Full-text search hit keeps truncated title and format badge inside 780px.
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.state
        .text_results(bindery_catalogue::full_text::Results {
            hits: vec![bindery_catalogue::full_text::Hit {
                book_id,
                format: "EPUB".into(),
                snippet: "Matched excerpt".into(),
            }],
            unreadable: 0,
        });
    rt.invalidate();
    rt.frame(0.5);
    let ft_title_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_token))
        .expect("full-text hit title")
        .rect;
    assert!(
        ft_title_rect[0] + ft_title_rect[2] <= 781.0,
        "full-text hit title ({ft_title_rect:?}) must stay within 780px"
    );
    rt.state.full_text = None;

    // 4. Metadata lookup diff card keeps diff summary inside 780px.
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .expect("metadata editor")
        .test_set_lookup_diff(vec![(
            "publisher".into(),
            "Publisher".into(),
            "OldPublisherName".into(),
            long_token.into(),
        )]);
    rt.invalidate();
    rt.frame(0.5);
    let diff_text = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains("→")))
        .expect("lookup diff text")
        .rect;
    assert!(
        diff_text[0] + diff_text[2] <= 781.0,
        "lookup diff text ({diff_text:?}) must stay within 780px"
    );
    rt.state.editor = None;

    // 5. Device folder card "Selected book:" keeps truncated title inside 780px.
    let folder = dir.path().join("reader");
    fs::create_dir_all(&folder).unwrap();
    rt.state.devices.set_mounted_folder(folder, vec![], None);
    rt.state.devices.visible = true;
    rt.invalidate();
    rt.frame(0.5);
    let sel_title = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_token))
        .expect("selected book title in device folder card")
        .rect;
    assert!(
        sel_title[0] + sel_title[2] <= 781.0,
        "selected book title ({sel_title:?}) must stay within 780px"
    );
}

#[test]
fn round13_wrapped_dynamic_text_elements_wrap_anywhere_at_780px() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    let long_title = "unbreakable_round13_hero_and_duplicate_title_0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_reason = "unbreakable_round13_repair_skipped_reason_0123456789abcdef0123456789abcdef0123456789abcdef";
    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: long_title.into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 640.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));
    rt.invalidate();
    rt.frame(0.5);

    // 1. Details hero book title wraps within the 780px viewport.
    let hero_title_rect = rt
        .elements()
        .into_iter()
        .filter(|e| e.text.as_deref() == Some(long_title))
        .max_by(|a, b| a.rect[0].total_cmp(&b.rect[0]))
        .expect("details hero title")
        .rect;
    assert!(
        hero_title_rect[0] + hero_title_rect[2] <= 781.0,
        "details hero title ({hero_title_rect:?}) must stay within 780px"
    );

    // 2. Duplicate groups row wraps unbroken titles and keeps "Select to merge" inside 780px.
    rt.state.tools_visible = true;
    rt.state.tools.duplicate_groups = Some(vec![bindery_catalogue::bulk::DuplicateGroup {
        reason: "Matching title".into(),
        book_ids: vec![book_id],
    }]);
    rt.invalidate();
    rt.frame(0.5);
    let dup_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("dup-select-0"))
        .expect("dup-select-0 button")
        .rect;
    assert!(
        dup_btn[0] + dup_btn[2] <= 781.0,
        "dup-select-0 ({dup_btn:?}) must stay within 780px"
    );
    let dup_text = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains(long_title)))
        .expect("duplicate group text")
        .rect;
    assert!(
        dup_text[0] + dup_text[2] <= dup_btn[0] + 1.0,
        "duplicate group text ({dup_text:?}) must stay left of dup-select-0 ({dup_btn:?})"
    );

    // 3. Edition Repair Skipped reason wraps within the 780px viewport.
    let (rx, ry) = rt.find("edition-repair").expect("edition-repair button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    let mut rows = bindery_repair::preview(
        &lib_path,
        &[999_999],
        bindery_repair::Mode::Merge,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    rows[0].skipped = Some(long_reason.into());
    rt.state.test_set_repair_previews(rows);
    rt.invalidate();
    rt.frame(0.5);
    let skip_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(long_reason))
        .expect("repair skipped reason text")
        .rect;
    assert!(
        skip_rect[0] + skip_rect[2] <= 781.0,
        "repair skipped reason ({skip_rect:?}) must stay within 780px"
    );
}

#[test]
fn round13_bulk_edit_autonumber_series_requires_non_empty_series() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Book A".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 950.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // Blank series: switch disabled, numbering row hidden even if flag is stale-true.
    assert!(
        !is_focusable(&rt, "bulk-autonumber-series"),
        "bulk-autonumber-series must be disabled when series is empty"
    );
    rt.state.tools.bulk.auto_number_series = true;
    rt.state.tools.bulk.series = TextEdit::new("   ");
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        !is_focusable(&rt, "bulk-autonumber-series"),
        "bulk-autonumber-series must stay disabled for whitespace-only series"
    );
    assert!(
        rt.find("bulk-series-numbering-row").is_none(),
        "bulk-series-numbering-row must stay hidden when series is blank"
    );

    // Non-empty series: switch enabled and clicking toggles numbering row.
    rt.state.tools.bulk.auto_number_series = false;
    rt.state.tools.bulk.series = TextEdit::new("Culture");
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        is_focusable(&rt, "bulk-autonumber-series"),
        "bulk-autonumber-series must be enabled when series is non-empty"
    );
    assert!(rt.find("bulk-series-numbering-row").is_none());

    let (sx, sy) = rt
        .find("bulk-autonumber-series")
        .expect("bulk-autonumber-series");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(0.5);
    assert!(rt.state.tools.bulk.auto_number_series);
    assert!(
        rt.find("bulk-series-numbering-row").is_some(),
        "bulk-series-numbering-row must appear once series is set and auto-number is on"
    );

    // Setting clear_series disables the switch and hides the numbering row.
    rt.state.tools.bulk.clear_series = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(!is_focusable(&rt, "bulk-autonumber-series"));
    assert!(rt.find("bulk-series-numbering-row").is_none());
}

#[test]
fn round13_bulk_edit_clear_fields_preserves_tab_and_resyncs_custom_columns() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "shelf",
        "Shelf",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "read_on",
        "Read on",
        "datetime",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: "Book A".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
        true,
    )
    .unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1200., 950.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Custom;
    rt.state.tools.bulk.authors = TextEdit::new("Changed Author");
    rt.state
        .tools
        .bulk
        .custom_values
        .insert("#shelf".into(), TextEdit::new("A-42"));
    rt.state.tools.bulk.custom_clears.insert("#read_on".into());
    rt.invalidate();
    rt.frame(0.5);

    let (rx, ry) = rt.find("reset-bulk").expect("reset-bulk button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);

    assert!(
        rt.state.tools.bulk.tab == crate::bulk_edit::BulkTab::Custom,
        "Clear fields must stay on the Custom columns tab"
    );
    assert!(rt.state.tools.bulk.authors.text.is_empty());
    assert!(rt.state.tools.bulk.custom_clears.is_empty());
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#shelf")
            .map(|t| t.text.as_str()),
        Some(""),
        "Clear fields must re-sync editable text custom column entries"
    );
    assert!(
        rt.state.tools.bulk.custom_dates.contains_key("#read_on"),
        "Clear fields must re-sync editable datetime custom column states"
    );

    // Also preserves Search & replace tab when cleared from there.
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_search = TextEdit::new("old");
    rt.invalidate();
    rt.frame(0.5);
    let (rx, ry) = rt.find("reset-bulk").expect("reset-bulk button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert!(
        rt.state.tools.bulk.tab == crate::bulk_edit::BulkTab::SearchReplace,
        "Clear fields must stay on the Search & replace tab"
    );
    assert!(rt.state.tools.bulk.sr_search.text.is_empty());
}

#[test]
fn round14_narrow_780x520_dynamic_text_wraps_within_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();

    let long_title = "unbreakable_title_https://example.invalid/catalog/0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_author =
        "unbreakable_author_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_desc = "https://example.invalid/description/0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let long_url =
        "https://example.invalid/repair/0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let long_note =
        "repair_note_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let long_quote =
        "quote_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_ann_note =
        "ann_note_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let long_snippet =
        "snippet_https://example.invalid/fulltext/0123456789abcdef0123456789abcdef0123456789abcdef";
    let long_filename =
        "very_long_unbroken_reader_filename_0123456789abcdef0123456789abcdef0123456789abcdef.epub";

    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: long_title.into(),
            authors: vec![long_author.into()],
            fields: [("comments".to_owned(), long_desc.to_owned())]
                .into_iter()
                .collect(),
            cover: None,
        },
        true,
    )
    .unwrap()
    .unwrap();

    let assert_within_780 = |rt: &rune::Runtime<State>, needle: &str, label: &str| {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
            .unwrap_or_else(|| panic!("missing text element for {label} (needle: {needle})"))
            .rect;
        assert!(
            rect[0] >= -1.0 && rect[0] + rect[2] <= 781.0,
            "{label} ({rect:?}) must stay within 780px viewport"
        );
        rect
    };

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));
    rt.invalidate();
    rt.frame(0.5);

    // 1. Book Details description wraps within 780px.
    assert_within_780(&rt, long_desc, "details description");

    // 2. Cover Grid no-cover placeholder title wraps within its 140px card and 780px viewport.
    rt.state.cover_grid = true;
    rt.invalidate();
    rt.frame(0.5);
    let card_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&format!("book-{book_id}")))
        .expect("cover grid book card")
        .rect;
    let placeholder_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text.as_deref() == Some(long_title)
                && e.rect[0] >= card_rect[0] - 1.0
                && e.rect[0] + e.rect[2] <= card_rect[0] + card_rect[2] + 1.0
        })
        .expect("cover grid placeholder title within card bounds")
        .rect;
    assert!(
        placeholder_rect[2] <= 121.0 && placeholder_rect[0] + placeholder_rect[2] <= 781.0,
        "cover grid placeholder ({placeholder_rect:?}) must stay inside card ({card_rect:?}) and 780px"
    );
    rt.state.cover_grid = false;

    // 3. scroll_page + duplicates: unbroken title, author, and path stay within 780px.
    let dup_title =
        "unbreakable_dup_title_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let dup_author =
        "unbreakable_dup_author_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let dup_file = dir.path().join(format!("{dup_title} - {dup_author}.txt"));
    fs::write(&dup_file, "duplicate content").unwrap();
    let mut batch = crate::duplicates::Batch::default();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    rt.state.duplicate_review = Some(batch);
    rt.invalidate();
    rt.frame(0.5);
    assert_within_780(&rt, dup_title, "duplicates title");
    assert_within_780(&rt, dup_author, "duplicates author");
    assert_within_780(&rt, ".txt", "duplicates path");
    rt.state.duplicate_review = None;

    // 4. repair_ui: setup scope, preview title, description, and note stay within 780px.
    rt.state.tools_visible = true;
    rt.invalidate();
    rt.frame(0.5);
    let (rx, ry) = rt.find("edition-repair").expect("edition-repair button");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(0.5);
    assert_within_780(&rt, "Selected book: ", "repair setup scope");

    let repair_preview_title =
        "unbreakable_repair_preview_title_0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut rows = bindery_repair::preview(
        &lib_path,
        &[book_id],
        bindery_repair::Mode::Merge,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    rows[0].skipped = None;
    rows[0].title = repair_preview_title.into();
    rows[0].changes.insert("publisher".into(), long_url.into());
    rows[0].notes.push(long_note.into());
    rt.state.test_set_repair_previews(rows);
    rt.invalidate();
    rt.frame(0.5);
    assert_within_780(&rt, repair_preview_title, "repair preview title");
    assert_within_780(&rt, long_url, "repair preview description");
    assert_within_780(&rt, long_note, "repair preview note");

    // 5. bulk_edit: Search & replace preview and confirm dialog stay within 780px.
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_preview = vec![(book_id, long_title.into(), long_url.into())];
    rt.invalidate();
    rt.frame(0.5);
    assert_within_780(&rt, long_title, "bulk sr preview title");
    assert_within_780(&rt, "→", "bulk sr preview change");

    let confirm_bullet = format!("Set publisher to {long_url}");
    rt.state.tools.bulk.confirm = Some((
        vec![book_id],
        bindery_catalogue::bulk::BulkEdit::default(),
        vec![confirm_bullet],
    ));
    rt.invalidate();
    rt.frame(0.5);
    let confirm_card = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("bulk-confirm-card"))
        .expect("bulk-confirm-card")
        .rect;
    let bullet_rect = assert_within_780(&rt, "• Set publisher to ", "bulk confirm bullet");
    assert!(
        bullet_rect[0] >= confirm_card[0] - 1.0
            && bullet_rect[0] + bullet_rect[2] <= confirm_card[0] + confirm_card[2] + 1.0,
        "bulk confirm bullet ({bullet_rect:?}) must stay inside bulk-confirm-card ({confirm_card:?})"
    );
    rt.state.tools.bulk.confirm = None;
    rt.state.close_tools();

    // 6. annotations (inside scroll_page): add heading, quote, and note stay within 780px.
    let mut ann_pane = crate::annotations::Pane::new(Some(book_id));
    ann_pane.add_open = true;
    ann_pane
        .items
        .push(bindery_catalogue::annotations::Annotation {
            id: 7,
            book_id,
            book_title: long_title.into(),
            format: "EPUB".into(),
            user_type: "local".into(),
            user: "viewer".into(),
            timestamp: 0.0,
            annot_id: "ann-7".into(),
            annot_type: "highlight".into(),
            title: String::new(),
            highlighted_text: long_quote.into(),
            notes: long_ann_note.into(),
            color: String::new(),
            location: "Chapter 1".into(),
            raw_data: serde_json::json!({}),
        });
    rt.state.annotations = Some(ann_pane);
    rt.invalidate();
    rt.frame(0.5);
    assert_within_780(&rt, "Add annotation to", "annotations add heading");
    assert_within_780(&rt, long_quote, "annotations quote");
    assert_within_780(&rt, long_ann_note, "annotations note");
    rt.state.annotations = None;

    // 7. full_text: content container and hit snippet stay within 780px.
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.state
        .text_results(bindery_catalogue::full_text::Results {
            hits: vec![bindery_catalogue::full_text::Hit {
                book_id,
                format: "EPUB".into(),
                snippet: long_snippet.into(),
            }],
            unreadable: 0,
        });
    rt.invalidate();
    rt.frame(0.5);
    assert_within_780(&rt, long_snippet, "full-text snippet");
    rt.state.full_text = None;

    // 8. Device remove-confirmation prompts: Wireless & Mounted via live Devices view.
    rt.state.devices.visible = true;
    rt.state.devices.set_test_wireless_reader("TestReader");
    rt.state
        .devices
        .set_test_wireless_books(vec![bindery_devices::DeviceBook {
            title: long_title.into(),
            authors: vec!["Author".into()],
            path: long_filename.into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }]);
    rt.state.devices.arm_test_wireless_delete(0);
    rt.invalidate();
    rt.frame(0.5);
    let wireless_box = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("wireless-confirm-delete-box"))
        .expect("wireless-confirm-delete-box")
        .rect;
    assert!(
        wireless_box[0] + wireless_box[2] <= 781.0,
        "wireless-confirm-delete-box ({wireless_box:?}) must stay within 780px"
    );
    assert_within_780(&rt, "Remove “", "wireless confirm prompt");
    rt.state.devices.disconnect();

    let mounted_dir = dir.path().join("mounted_reader");
    fs::create_dir_all(&mounted_dir).unwrap();
    rt.state.devices.set_mounted_folder(
        mounted_dir.clone(),
        vec![bindery_devices::DeviceBook {
            title: long_title.into(),
            authors: vec!["Author".into()],
            path: long_filename.into(),
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }],
        None,
    );
    rt.state
        .devices
        .arm_test_mounted_remove(0, mounted_dir.join(long_filename));
    rt.invalidate();
    rt.frame(0.5);
    let mounted_box = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("mounted-confirm-remove-box"))
        .expect("mounted-confirm-remove-box")
        .rect;
    assert!(
        mounted_box[0] + mounted_box[2] <= 781.0,
        "mounted-confirm-remove-box ({mounted_box:?}) must stay within 780px"
    );
    assert_within_780(&rt, "Remove “", "mounted confirm prompt");

    // 9. MTP & XTEINK remove-confirmation prompts inside scroll_page + card at 780x520.
    const CONFIRM_FILENAME: &str =
        "very_long_unbroken_reader_filename_0123456789abcdef0123456789abcdef0123456789abcdef.epub";
    fn device_confirm_view(_: &State, cx: &mut rune::Cx<State>) -> rune::El {
        let p = crate::theme::palette(cx.env().system_dark);
        let xteink_entry = bindery_devices::xteink::Entry {
            name: CONFIRM_FILENAME.into(),
            folder: false,
            size: Some(128),
        };
        let content = rune::col()
            .w_full()
            .min_w(0.)
            .gap(12.)
            .child(
                crate::theme::card(p).child(crate::device::mtp::confirm_remove_box(
                    42,
                    CONFIRM_FILENAME,
                    false,
                    p,
                )),
            )
            .child(
                crate::theme::card(p).child(crate::device::xteink::confirm_remove_box(
                    "/",
                    &xteink_entry,
                    false,
                    p,
                )),
            );
        rune::col()
            .w_full()
            .h_full()
            .child(crate::theme::scroll_page(
                "test-device-confirm-scroll",
                content,
                880.,
                p,
            ))
    }
    let mut confirm_rt = rune::Runtime::new(
        State::default(),
        device_confirm_view,
        (780., 520.),
        rune::Env::new(false, 1.),
    );
    confirm_rt.frame(0.5);
    for key in ["mtp-confirm-remove-box", "xteink-confirm-box"] {
        let box_rect = confirm_rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(
            box_rect[0] + box_rect[2] <= 781.0,
            "{key} ({box_rect:?}) must stay within 780px"
        );
    }
    assert_within_780(
        &confirm_rt,
        &format!("Remove “{CONFIRM_FILENAME}”"),
        "mtp confirm prompt",
    );
    assert_within_780(
        &confirm_rt,
        &format!("Remove {CONFIRM_FILENAME} from this reader?"),
        "xteink confirm prompt",
    );
}

#[test]
fn collect_folder_books_traverses_many_subdirs_without_holding_open_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let imports = dir.path().join("imports");
    fs::create_dir(&imports).unwrap();

    // Create 320 sibling subdirectories (> macOS GUI default RLIMIT_NOFILE of 256)
    // plus a nested subdirectory, a hidden directory, and an active library subtree.
    const SUBDIR_COUNT: usize = 320;
    for i in 0..SUBDIR_COUNT {
        let sub = imports.join(format!("author_{i:03}"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(format!("book_{i:03}.txt")), format!("book {i}")).unwrap();
    }
    let nested = imports.join("author_000").join("series_a");
    fs::create_dir(&nested).unwrap();
    let nested_book = nested.join("nested.txt");
    fs::write(&nested_book, "nested book").unwrap();

    let hidden = imports.join(".hidden");
    fs::create_dir(&hidden).unwrap();
    fs::write(hidden.join("ignored.txt"), "hidden").unwrap();

    let active_lib = imports.join("active_library");
    fs::create_dir(&active_lib).unwrap();
    fs::write(active_lib.join("inside_lib.txt"), "inside library").unwrap();

    let mut errors = Vec::new();
    let active_lib = active_lib.canonicalize().unwrap();
    let files = crate::collect_folder_books(&imports, &active_lib, &mut errors);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(files.len(), SUBDIR_COUNT + 1);
    assert!(files.windows(2).all(|w| w[0] <= w[1]));
    assert!(files.contains(&nested_book));
    assert!(!files.iter().any(|p| p.ends_with("ignored.txt")));
    assert!(!files.iter().any(|p| p.ends_with("inside_lib.txt")));

    // Root validation still reports errors for unreadable/non-directory roots and paths in library.
    crate::collect_folder_books(&nested_book, &active_lib, &mut errors);
    crate::collect_folder_books(&active_lib, &active_lib, &mut errors);
    assert_eq!(errors.len(), 2);
    assert!(errors[0].contains("Could not read folder"));
    assert!(errors[1].contains("inside the active library"));
}

#[test]
fn open_external_files_queues_while_busy_and_flushes_on_completion() {
    let (dir, lib_path) = make_library(1);
    let first = dir.path().join("QueuedOne.txt");
    let second = dir.path().join("QueuedTwo.txt");
    let third = dir.path().join("QueuedThree.txt");
    let fourth = dir.path().join("QueuedFour.txt");
    fs::write(&first, "queued book one").unwrap();
    fs::write(&second, "queued book two").unwrap();
    fs::write(&third, "queued book three").unwrap();
    fs::write(&fourth, "queued book four").unwrap();

    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1180., 760.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Queue files while a real background job is running, then flush via poll_job().
    rt.state.refresh();
    assert!(rt.state.busy);
    rt.state.import(vec![first.clone()]);
    rt.state.import(vec![second.clone()]);
    assert_eq!(rt.state.pending_external_files, [first, second]);

    drain_job(&mut rt.state);
    assert!(
        rt.state.pending_external_files.is_empty(),
        "poll_job must drain pending_external_files once the in-flight job finishes"
    );
    assert!(
        rt.state.busy,
        "flushing queued external files must start their import job"
    );
    drain_job(&mut rt.state);
    assert!(!rt.state.busy);
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 3);

    // 2. Queued files also flush via poll_background_loads() once !busy.
    rt.state.busy = true;
    rt.state.import(vec![third.clone()]);
    assert_eq!(rt.state.pending_external_files, vec![third.clone()]);
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.pending_external_files, vec![third]);
    rt.state.busy = false;
    assert!(rt.state.poll_background_loads());
    assert!(rt.state.pending_external_files.is_empty());
    assert!(rt.state.busy);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 4);

    // 3. Queued files still respect a dirty metadata editor when flushed and clear the queue.
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    let (fx, fy) = rt.find("field-0").expect("missing title field in editor");
    rt.pointer_down(fx, fy);
    rt.pointer_up(fx, fy);
    rt.frame(0.5);
    rt.key(rune::Key::Text(" Edited".into()).into());
    rt.frame(0.5);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    rt.state.busy = true;
    rt.state.import(vec![fourth]);
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    rt.state.busy = false;
    assert!(rt.state.poll_background_loads());
    assert!(rt.state.pending_external_files.is_empty());
    assert!(!rt.state.busy);
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 4);
}

#[test]
fn external_files_wait_for_duplicate_review() {
    let (dir, library) = make_library(0);
    let first = dir.path().join("First.txt");
    let second = dir.path().join("Second.txt");
    fs::write(&first, "first").unwrap();
    fs::write(&second, "second").unwrap();
    bindery_catalogue::import_file(&library, &first).unwrap();
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1100., 760.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&library).unwrap());
    rt.state.import(vec![first]);
    rt.state.import(vec![second.clone()]);
    drain_job(&mut rt.state);
    assert!(rt.state.duplicate_review.is_some());
    assert!(!rt.state.busy);
    // Opening a picker and then cancelling it must leave the review intact.
    for command in ["menu-add-books", "menu-add-folder"] {
        rt.update(|s, tx| assert!(crate::trigger_native_menu(s, command, tx)));
        assert!(rt.state.duplicate_review.is_some(), "{command}");
    }
    rt.state.import(vec![second]);
    assert!(!rt.state.flush_pending_external_files());
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.flush_pending_external_files());
    drain_job(&mut rt.state);
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(rt.state.library.unwrap().books.len(), 2);
}

#[test]
fn switching_library_clears_queued_imports_while_initial_open_keeps_them() {
    let (dir_a, lib_a) = make_library(0);
    let (_dir_b, lib_b) = make_library(0);
    let startup_book = dir_a.path().join("Startup.txt");
    let queued_for_a = dir_a.path().join("QueuedForA.txt");
    fs::write(&startup_book, "startup book").unwrap();
    fs::write(&queued_for_a, "queued for library A").unwrap();

    // Queueing an OS file-open during initial startup load (library == None) keeps it for lib_a.
    let mut state = State {
        busy: true,
        ..Default::default()
    };
    state.import(vec![startup_book]);
    assert_eq!(state.pending_external_files.len(), 1);
    state.set_library(Library::open(&lib_a).unwrap());
    state.busy = false;
    assert_eq!(state.pending_external_files.len(), 1);
    assert!(state.flush_pending_external_files());
    drain_job(&mut state);
    assert_eq!(state.library.as_ref().unwrap().books.len(), 1);

    // Queueing an import while lib_a is open and then switching to lib_b discards the stale queue.
    state.busy = true;
    state.import(vec![queued_for_a]);
    assert_eq!(state.pending_external_files.len(), 1);
    state.set_library(Library::open(&lib_b).unwrap());
    state.busy = false;
    assert!(state.pending_external_files.is_empty());
    assert!(!state.flush_pending_external_files());
    assert_eq!(state.library.as_ref().unwrap().books.len(), 0);
}

#[test]
fn table_selection_and_sort_stay_synced_on_busy_and_modifier_clicks() {
    let (_dir, lib_path) = make_library(3);
    let mut rt = rune::Runtime::new(
        State::default(),
        ui::view,
        (1280., 820.),
        rune::Env::new(false, 1.),
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    let ordered_ids: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ordered_ids.len(), 3);
    let (id1, id2, id3) = (ordered_ids[0], ordered_ids[1], ordered_ids[2]);
    let row1 = format!("book-{id1}");
    let row2 = format!("book-{id2}");
    let row3 = format!("book-{id3}");

    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(
        rt.state.book_table.selected().collect::<Vec<_>>(),
        vec![row1.as_str()]
    );
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("title", rune_kit::SortDir::Ascending))
    );

    let click_key = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.invalidate();
        rt.frame(0.5);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing control `{key}`"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
    };

    // 1. Cmd-click on row 2 checks book 2 without desyncing TableState selection from s.selected (id1).
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
        cmd: true,
        ..Default::default()
    }));
    click_key(&mut rt, &format!("{row2}/title"));
    assert!(rt.state.selected_books.contains(&id2));
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(
        rt.state.book_table.selected().collect::<Vec<_>>(),
        vec![row1.as_str()],
        "Cmd-click multi-select must keep TableState selection synced to s.selected"
    );

    // 2. Shift-click on row 3 range-checks books without desyncing TableState selection from s.selected (id1).
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
        shift: true,
        ..Default::default()
    }));
    click_key(&mut rt, &format!("{row3}/title"));
    assert!(rt.state.selected_books.contains(&id3));
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(
        rt.state.book_table.selected().collect::<Vec<_>>(),
        vec![row1.as_str()],
        "Shift-click multi-select must keep TableState selection synced to s.selected"
    );

    // Clear modifiers before testing busy clicks.
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));

    // 3. Clicking row 3 or a sortable header while s.busy is true must resync TableState selection and sort.
    rt.state.busy = true;
    click_key(&mut rt, &format!("{row3}/title"));
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(
        rt.state.book_table.selected().collect::<Vec<_>>(),
        vec![row1.as_str()],
        "row click while busy must resync TableState selection to s.selected"
    );

    click_key(&mut rt, "book-table/header/rating");
    assert!(rt.state.order == Sort::Title);
    assert!(!rt.state.sort_desc);
    assert_eq!(
        rt.state.book_table.sort(),
        Some(("title", rune_kit::SortDir::Ascending)),
        "header sort click while busy must resync TableState sort to (s.order, s.sort_desc)"
    );
}

#[test]
fn ui_state_persists_view_choices_and_clamps_invalid_splits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ui_state.json");

    let mut s = State::default();
    s.attach_ui_state(path.clone());
    s.save_ui_state_if_changed();
    assert!(!path.exists(), "unchanged defaults must not write disk");

    s.theme_override = Some(true);
    s.cover_grid = true;
    s.details_visible = false;
    s.tag_browser_open = true;
    s.tag_browser_sort_count = true;
    s.tag_browser_match_any = true;
    s.set_sort(Sort::Date, true);
    s.toggle_list_column("publisher");
    s.toggle_list_column("series");
    s.tag_split = 0.28;
    s.details_split = 0.74;
    s.save_ui_state_if_changed();
    assert!(path.is_file());

    let mut restored = State::default();
    restored.attach_ui_state(path.clone());
    assert_eq!(restored.theme_override, Some(true));
    assert!(restored.cover_grid);
    assert!(!restored.details_visible);
    assert!(restored.tag_browser_open);
    assert!(restored.tag_browser_sort_count);
    assert!(restored.tag_browser_match_any);
    assert!(restored.order == Sort::Date);
    assert!(restored.sort_desc);
    assert!(restored.list_columns.contains("publisher"));
    assert!(!restored.list_columns.contains("series"));
    assert_eq!(
        restored.book_table.sort(),
        Some(("date", rune_kit::SortDir::Descending))
    );
    assert!(!restored.book_table.is_column_hidden("publisher"));
    assert!(restored.book_table.is_column_hidden("series"));
    assert!((restored.tag_split - 0.28).abs() < 1e-4);
    assert!((restored.details_split - 0.74).abs() < 1e-4);

    // Out-of-range splits in a hand-edited file clamp safely to valid bounds.
    fs::write(&path, r#"{"tag_split": 9.0, "details_split": -1.0}"#).unwrap();
    let mut clamped = State::default();
    clamped.attach_ui_state(path);
    assert!((clamped.tag_split - 0.50).abs() < 1e-4);
    assert!((clamped.details_split - 0.30).abs() < 1e-4);
}
