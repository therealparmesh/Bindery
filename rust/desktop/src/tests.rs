use crate::{BulkPanel, Library, PAGE_SIZE, Sort, State, actions, parse_cli_args, ui};
use rune::TextEdit;
use std::{collections::BTreeMap, ffi::OsString, fs, path::PathBuf};

pub(crate) fn test_runtime(size: (f32, f32)) -> rune::Runtime<State> {
    test_runtime_with(State::default(), size)
}

pub(crate) fn test_runtime_with(state: State, size: (f32, f32)) -> rune::Runtime<State> {
    test_runtime_env(state, size, rune::Env::new(false, 1.))
}

pub(crate) fn test_runtime_env(
    state: State,
    size: (f32, f32),
    env: rune::Env,
) -> rune::Runtime<State> {
    rune::Runtime::new(state, ui::view, size, env)
}

pub(crate) fn drain_update(state: &mut State) -> crate::actions::Result<crate::Update> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if let Some(res) = state.job.take() {
            return res;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("Background job timed out");
}

pub(crate) fn find_element(rt: &rune::Runtime<State>, key: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
}

fn focus_within(rt: &mut rune::Runtime<State>, key: &str) -> bool {
    let mut within = false;
    rt.update(|_, tx| {
        within = tx.focus_within(key);
    });
    within
}

pub(crate) fn drain_job(state: &mut State) {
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

pub(crate) fn drain_ui_job(rt: &mut rune::Runtime<State>) {
    drain_job(&mut rt.state);
    rt.invalidate();
    rt.frame(1. / 60.);
}

pub(crate) fn run_isolated_config(test_name: &str, with_model_dir: bool) -> Option<PathBuf> {
    const GUARD: &str = "BINDERY_TEST_ISOLATED_CONFIG";
    if std::env::var_os(GUARD).as_deref() != Some(std::ffi::OsStr::new(test_name)) {
        let temp = tempfile::tempdir().unwrap();
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", test_name]).env(GUARD, test_name);
        if with_model_dir {
            cmd.env("BINDERY_CONFIG_DIRECTORY", temp.path().join("cfg"))
                .env("BINDERY_MODEL_DIR", temp.path().join("models"));
        } else {
            cmd.env("BINDERY_CONFIG_DIRECTORY", temp.path());
        }
        let child = cmd.output().unwrap();
        assert!(
            child.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr),
        );
        return None;
    }
    Some(PathBuf::from(
        std::env::var_os("BINDERY_CONFIG_DIRECTORY").unwrap(),
    ))
}

pub(crate) fn wait_cover(state: &mut State) {
    for _ in 0..400 {
        if state.poll_cover_loaders() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("Background cover loader timed out");
}

pub(crate) fn click(rt: &mut rune::Runtime<State>, key: &str) {
    rt.invalidate();
    rt.frame(0.5);
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing control `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.5);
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
fn parse_cli_args_collects_positional_files_and_queues_existing_startup_imports() {
    let parse = |xs: &[&str]| parse_cli_args(xs.iter().map(OsString::from));

    assert_eq!(parse(&["--library"]), (None, vec![]));
    assert_eq!(
        parse(&["--script", "a.txt"]),
        (None, vec![PathBuf::from("a.txt")])
    );
    assert_eq!(
        parse(&["--other", "x", "--library", "/tmp/a", "--tail"]),
        (Some(OsString::from("/tmp/a")), vec![PathBuf::from("x")])
    );
    assert_eq!(
        parse(&[
            "--library",
            "/tmp/lib",
            "--unknown-flag",
            "first.epub",
            "second.pdf",
        ]),
        (
            Some(OsString::from("/tmp/lib")),
            vec![PathBuf::from("first.epub"), PathBuf::from("second.pdf")]
        )
    );
    assert_eq!(
        parse(&["--library=/tmp/lib2", "only.epub"]),
        (
            Some(OsString::from("/tmp/lib2")),
            vec![PathBuf::from("only.epub")]
        )
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw_path = std::ffi::OsStr::from_bytes(b"/tmp/lib-\xff").to_os_string();
        let mut eq_arg = OsString::from("--library=");
        eq_arg.push(&raw_path);
        assert_eq!(
            parse_cli_args([eq_arg, OsString::from("book.epub")].into_iter()),
            (Some(raw_path), vec![PathBuf::from("book.epub")])
        );
    }
    // `--` ends option parsing so dashed filenames and `--library` are treated as positional paths.
    assert_eq!(
        parse(&["--library", "/tmp/lib", "--", "--dashed.epub", "--library"]),
        (
            Some(OsString::from("/tmp/lib")),
            vec![PathBuf::from("--dashed.epub"), PathBuf::from("--library")]
        )
    );
    assert_eq!(
        parse(&["--", "--library", "/tmp/not-a-flag"]),
        (
            None,
            vec![PathBuf::from("--library"), PathBuf::from("/tmp/not-a-flag")]
        )
    );

    // End-to-end startup queueing: ignores non-existent args and imports existing files & folders.
    let (dir, lib_path) = make_library(0);
    let book_a = dir.path().join("CliBook.txt");
    let dashed_book = dir.path().join("--DashedBook.txt");
    let folder = dir.path().join("CliFolder");
    fs::create_dir(&folder).unwrap();
    let folder_book = folder.join("FolderBook.txt");
    let missing = dir.path().join("missing.epub");
    fs::write(&book_a, b"opened from cli").unwrap();
    fs::write(&dashed_book, b"dashed cli book").unwrap();
    fs::write(&folder_book, b"folder cli book").unwrap();

    let (cli_lib, cli_files) = parse_cli_args(
        [
            OsString::from("--library"),
            lib_path.as_os_str().to_owned(),
            OsString::from("--ignored-flag"),
            book_a.as_os_str().to_owned(),
            missing.as_os_str().to_owned(),
            folder.as_os_str().to_owned(),
            OsString::from("--"),
            dashed_book.as_os_str().to_owned(),
        ]
        .into_iter(),
    );
    assert_eq!(cli_lib, Some(lib_path.as_os_str().to_owned()));

    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    state.queue_startup_files(cli_files);
    assert_eq!(
        state.pending_external_files,
        vec![book_a, folder, dashed_book]
    );
    assert!(state.poll_background_loads());
    drain_job(&mut state);
    assert_eq!(state.library.as_ref().unwrap().books.len(), 3);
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

    // Destination inside library (including via symlink) must be rejected.
    let inside = lib.join("illegal.epub");
    assert!(actions::convert(&lib, book.id, &src, &inside).is_err());
    #[cfg(unix)]
    {
        let link = dir.path().join("lib-link");
        std::os::unix::fs::symlink(&lib, &link).unwrap();
        assert!(actions::convert(&link, book.id, &src, &inside).is_err());
        assert!(actions::export_copy(&link, book.id, &src, &inside).is_err());
        assert!(!inside.exists());
    }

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
    let attached_before = fs::read(&src).unwrap();

    assert!(actions::export_copy(&lib, id, &src, &lib.join("bad.epub")).is_err());

    let out = dir.path().join("exported.epub");
    actions::export_copy(&lib, id, &src, &out).unwrap();
    assert_eq!(fs::read(&src).unwrap(), attached_before);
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
    state.mark_prefs_dirty(crate::prefs_ui::PrefsSection::Adding);
    state.mark_prefs_dirty(crate::prefs_ui::PrefsSection::Conversion);
    state.mark_prefs_dirty(crate::prefs_ui::PrefsSection::Metadata);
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
    state.full_text = Some(Default::default());

    state.set_library(Library::open(&lib2).unwrap());
    assert_eq!(state.query.text, "");
    assert_eq!(state.matches.len(), 1);
    assert!(state.full_text.is_none());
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
fn system_open_command_and_library_boundary_validation() {
    let (dir, lib) = make_library(1);
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "not in library").unwrap();
    let mut tx = rune::Tx::default();
    // Refuses files outside the managed library root and missing paths.
    assert!(actions::open_with_system(&lib, &outside, &mut tx).is_err());
    assert!(actions::open_with_system(&lib, &lib.join("missing.epub"), &mut tx).is_err());

    // Verify View and Reveal folder emit real Rune OS path requests without spawning subprocesses.
    let mut rt = test_runtime((1100., 780.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);
    click(&mut rt, "view-book");
    let open_reqs = rt.take_path_requests();
    assert_eq!(open_reqs.len(), 1);
    assert_eq!(open_reqs[0].action, rune::PathAction::Open);
    assert!(open_reqs[0].path.starts_with(lib.canonicalize().unwrap()));

    click(&mut rt, "open-folder");
    let reveal_reqs = rt.take_path_requests();
    assert_eq!(reveal_reqs.len(), 1);
    assert_eq!(reveal_reqs[0].action, rune::PathAction::Reveal);
    assert!(reveal_reqs[0].path.starts_with(lib.canonicalize().unwrap()));

    // Verify per-book Convert drawer links cleanly to global Conversion preferences.
    rt.state.conversion_visible = true;
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "open-conversion-prefs");
    assert!(rt.state.tools_visible);
    assert!(rt.find("prefs-conversion-panel").is_some());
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
    let mut rt = test_runtime((1100., 780.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(pdf_id));
    rt.invalidate();
    rt.frame(1. / 60.);
    assert!(rt.find("view-book").is_some());
    // PDF format enables Convert to library and opens conversion choices.
    click(&mut rt, "convert-library");
    assert!(rt.state.conversion_visible);
    // Open rune_kit::Combobox for conversion target formats, verify EPUB and search-filter for PDF
    click(&mut rt, "convert-target-trigger");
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
    let convert_btn = find_element(&rt, "convert-library")
        .expect("convert-library button must remain rendered when disabled");
    assert!(
        !convert_btn.focusable,
        "convert-library must be disabled for LRF"
    );
    click(&mut rt, "convert-library");
    assert!(!rt.state.conversion_visible);
    assert!(rt.find("convert-target-trigger").is_none());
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

    let mut rt = test_runtime((1240., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id3));
    rt.state.edit();
    rt.invalidate();
    rt.frame(1. / 60.);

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

    // Verify all staged changes serialize cleanly (publisher, series, series_index=4, tags, rating=4).
    let staged = ed.changes().unwrap();
    assert_eq!(
        staged.fields.get("publisher").map(String::as_str),
        Some("Putnam")
    );
    assert_eq!(
        staged.fields.get("series").map(String::as_str),
        Some("Dune")
    );
    assert_eq!(
        staged.fields.get("series_index").map(String::as_str),
        Some("4")
    );
    assert!(
        staged
            .fields
            .get("tags")
            .is_some_and(|t| t.contains("Classic"))
    );
    assert_eq!(staged.fields.get("rating").map(String::as_str), Some("4"));

    // Open editor cleanly on another book via stepping when clean
    rt.state.select(Some(id3));
    rt.state.edit();
    assert!(rt.state.adjacent_book_id(id3, -1).is_some());
    click(&mut rt, "edit-prev-book");
    assert_ne!(rt.state.selected, Some(id3));
    assert!(rt.state.editor.is_some());

    // Esc closes the metadata editor
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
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

    let mut rt = test_runtime((1280., 820.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(1. / 60.);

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

    let mut rt = test_runtime((1280., 880.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id1));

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

    let mut rt = test_runtime((1240., 880.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id));
    rt.state.edit();
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("title"),
        "Overwritten Title"
    );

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

    let mut rt = test_runtime((1240., 840.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();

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
fn live_autocomplete_click_survives_focus_within() {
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
    let _ = add("1.txt", "First", "Chilton");
    let id2 = add("2.txt", "Second", "");

    let mut rt = test_runtime((1240., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id2));
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);

    // Focus Publisher input directly (WITHOUT clicking Pick…) and click the live suggestion chip
    click(&mut rt, "field-5");
    click(&mut rt, "pick-publisher-0");
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("publisher"),
        "Chilton"
    );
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

    let mut rt = test_runtime((1240., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.add_tags = rune::TextEdit::new("Classic, Sci");
    rt.invalidate();
    rt.frame(0.5);

    // Focusing Add tags opens live suggestions filtered by the trailing partial token "Sci",
    // excluding already-entered "Classic", and clicking "Sci-Fi" replaces "Sci" cleanly.
    click(&mut rt, "bulk-input-add_tags");
    click(&mut rt, "bulk-pick-add_tags-0");
    assert_eq!(rt.state.tools.bulk.add_tags.text, "Classic, Sci-Fi");
}

#[test]
fn preferences_tabs_adding_conversion_and_metadata_render_and_toggle() {
    let (_dir, lib) = make_library(1);
    let mut rt = test_runtime((1240., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !rt.state.tools.prefs.loaded {
        rt.state.poll_background_loads();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rt.invalidate();
    rt.frame(0.5);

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

    // 2. Conversion preferences tab exposes unified controls (output format, auto-convert,
    //    smarten punctuation, PDF page size) with a single Save preferences button.
    click(&mut rt, "prefs-conversion");
    assert!(rt.find("prefs-conversion-panel").is_some());
    assert!(rt.find("pref-output-format-trigger").is_some());
    click(&mut rt, "pref-output-format-trigger");
    assert!(rt.find("pref-output-format-option-epub").is_some());
    assert!(rt.find("pref-output-format-option-kepub").is_some());
    click(&mut rt, "pref-output-format-trigger");
    let smarten_before = rt.state.tools.prefs.smarten_punctuation;
    click(&mut rt, "pref-smarten-punctuation");
    assert_eq!(rt.state.tools.prefs.smarten_punctuation, !smarten_before);
    click(&mut rt, "pref-pdf-page-size/segment1");
    assert_eq!(
        rt.state.tools.prefs.pdf_page_size,
        bindery_catalogue::conversion_preferences::PdfPageSize::A4
    );
    assert!(rt.find("pref-save-conversion").is_some());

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
    click(&mut rt, "pref-sources");
    click(&mut rt, "pref-source-Edelweiss");
    assert_eq!(
        rt.state.tools.prefs.metadata.sources.get("Edelweiss"),
        Some(&!edel_before)
    );
    click(&mut rt, "pref-amazon-domain-trigger");
    click(&mut rt, "pref-amazon-domain-option-uk");
    assert_eq!(rt.state.tools.prefs.metadata.amazon_domain, "uk");

    // 4. Export preferences tab lives inline in Preferences with structured layout & format controls.
    click(&mut rt, "prefs-export");
    assert!(rt.find("prefs-export-card").is_some());
    click(&mut rt, "pref-export-layout/segment2");
    assert_eq!(
        rt.state.tools.prefs.export_layout,
        crate::prefs_ui::ExportLayout::TitleAuthor
    );
    assert!(rt.find("pref-export-template").is_none());
    click(&mut rt, "pref-export-layout/segment3");
    assert!(rt.find("pref-export-template").is_some());
    click(&mut rt, "pref-export-formats-mode/segment1");
    assert!(rt.find("pref-export-fmt-txt").is_some());
    assert!(rt.find("pref-save-export").is_some());
}

#[test]
fn table_column_toggle_preserves_hidden_state() {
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
}

#[test]
fn convertible_formats_in_order_respects_input_format_order() {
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
    let picked = crate::convertible_formats_in_order(
        &formats,
        &["AZW3".into(), "EPUB".into(), "TXT".into()],
    );
    assert_eq!(picked.first().map(|f| f.name.as_str()), Some("AZW3"));
    let picked2 = crate::convertible_formats_in_order(&formats, &["TXT".into(), "EPUB".into()]);
    assert_eq!(picked2.first().map(|f| f.name.as_str()), Some("TXT"));
    // PDF alone is convertible; legacy LRF alone returns empty.
    let pdf_only = vec![Format {
        name: "PDF".into(),
        stem: "paper".into(),
    }];
    assert_eq!(
        crate::convertible_formats_in_order(&pdf_only, &["PDF".into()])
            .first()
            .map(|f| f.name.as_str()),
        Some("PDF")
    );
    let lrf_only = vec![Format {
        name: "LRF".into(),
        stem: "legacy".into(),
    }];
    assert!(crate::convertible_formats_in_order(&lrf_only, &["LRF".into()]).is_empty());
}

#[test]
fn cover_grid_columns_tag_browser_shortcuts_and_bulk_tabs() {
    let (_dir, lib) = make_library(4);
    bindery_catalogue::custom::create(&lib, "shelf", "Shelf", "text", false, serde_json::json!({}))
        .unwrap();
    let mut rt = test_runtime((1280., 820.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);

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
        focus_within(&mut rt, "search"),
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
    let mut rt = test_runtime((1280., 880.));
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
    click(&mut rt, "detail-more-actions");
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

    let mut rt = test_runtime((1200., 860.));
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

    click(&mut rt, "ann-add-toggle");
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
    let mut rt = test_runtime((1280., 820.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);

    // Focus Tag Browser filter and type shortcut letters, `/`, Cmd+A, and Backspace.
    click(&mut rt, "tb-filter");
    assert!(focus_within(&mut rt, "tb-filter"));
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
        !focus_within(&mut rt, "search"),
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

    let mut rt = test_runtime((1280., 820.));
    rt.state.set_library(opened);
    rt.state.toggle_list_column("date");
    rt.invalidate();
    rt.frame(0.5);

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
    let mut bulk = crate::bulk_edit::BulkState::default();
    bulk.author_sort = TextEdit::new("Manual, Stale");
    bulk.auto_author_sort = true;
    let (spec, summary) = bulk.build_spec_with_columns(&[]);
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

    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib1).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    // Focus `"search"` by clicking the search box.
    click(&mut rt, "search");
    assert!(
        focus_within(&mut rt, "search"),
        "clicking search input must focus `search`"
    );

    // Same-library reload (e.g. Cmd+R refresh or wireless sync) must preserve Rune focus on `search`.
    rt.state.set_library(Library::open(&lib1).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        focus_within(&mut rt, "search"),
        "same-library reload must keep Rune focus on `search`"
    );

    // Typing `e` into the still-focused search box must type into query, not open Metadata Editor.
    rt.key(rune::Key::Text("e".into()).into());
    rt.frame(1. / 60.);
    assert_eq!(rt.state.query.text, "e");
    assert!(
        rt.state.editor.is_none(),
        "`e` in still-focused search box after same-library reload must not open editor"
    );

    // Switching to a different library resets the query cleanly.
    rt.state.set_library(Library::open(&lib2).unwrap());
    assert!(rt.state.query.text.is_empty());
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

    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "field-0");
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

    let mut rt = test_runtime((1200., 860.));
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
        rt.state.editor = None;
        rt.state.full_text = None;
        rt.state.select(Some(first_id));
        rt.state.send_current_to_connected();
        drain_job(&mut rt.state);
        assert!(rt.state.devices.visible);
        assert!(rt.state.devices.has_conversion());
    };

    // 1. Direct state navigation helpers: open_bulk_editor, open_tools.
    arm_prompt(&mut rt);
    rt.state.open_bulk_editor();
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());

    arm_prompt(&mut rt);
    rt.state.open_tools();
    assert!(!rt.state.devices.visible && !rt.state.devices.has_conversion());

    // 2. Native menu actions are blocked while the conversion confirmation modal is open,
    //    and leave Devices once the modal is dismissed.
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
        assert!(
            rt.state.devices.visible && rt.state.devices.has_conversion(),
            "{menu_id} must be blocked while the conversion dialog modal is open"
        );
        rt.state.devices.clear_conversion();
        rt.update(|s, tx| {
            assert!(crate::trigger_native_menu(s, menu_id, tx));
        });
        if rt.state.busy {
            drain_job(&mut rt.state);
        }
        assert!(
            !rt.state.devices.visible && !rt.state.devices.has_conversion(),
            "{menu_id} must leave Devices after conversion dialog is dismissed"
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

    let mut rt = test_runtime((1280., 2200.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);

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
    let mut rt = test_runtime_with(state, (1240., 860.));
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

    let mut rt = test_runtime((1280., 1600.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Status banner dismiss button clears message and resets severity.
    rt.state
        .set_success("Saved “The Error of Our Ways” to /tmp/error.epub.");
    click(&mut rt, "status/close");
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
    click(&mut rt, "prefs-conversion");
    let before = rt.state.tools.prefs.auto_convert;
    click(&mut rt, "pref-auto-convert-send");
    assert_eq!(rt.state.tools.prefs.auto_convert, !before);
    assert!(rt.state.tools.prefs.conversion_dirty);
    // Switching tabs must not wipe the unsaved edit.
    click(&mut rt, "prefs-metadata");
    click(&mut rt, "prefs-conversion");
    assert_eq!(rt.state.tools.prefs.auto_convert, !before);
    // Stale PrefsLoaded result must be ignored while dirty.
    let stale = crate::prefs_ui::LoadedPrefs::load(true);
    rt.state.apply_loaded_prefs(stale);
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
        ed.custom_number_mut("#score")
            .unwrap()
            .edit_mut()
            .replace_text("abc");
        assert!(ed.is_dirty());
        assert!(ed.changes().is_err());
        ed.set_field_text("#score", "2.0".into());
    }
    // Open enumeration Select: legacy value is included; Escape closes popover without closing editor.
    click(&mut rt, "custom-#status-trigger");
    assert!(
        rt.state
            .editor
            .as_ref()
            .unwrap()
            .custom_select_is_open("#status")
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
fn offloaded_clipboard_and_author_sort_guard() {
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
    wait_cover(&mut state);
    let mut rt = test_runtime_with(state, (1200., 860.));
    // 1. Copy cover to clipboard offloads decoding and copies via tx in poll_job.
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

    // 2. AuthorSortComputed ignores stale results for a different book_id.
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

    // 1. Same-library reload preserves a dirty Metadata Editor instead of clobbering it.
    let mut s = State::default();
    s.set_library(Library::open(&lib_root).unwrap());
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
    s.apply_update(Ok(crate::Update::MetadataPrefsSaved(false)), None);
    assert!(!s.tools.prefs.metadata_dirty);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);

    // 5. strip_html_description decodes &amp; last (no double-unescaping) and preserves literal `<`.
    assert_eq!(
        ui::strip_html_description("<p>A &amp;lt; B &amp; C &lt;D&gt;</p>"),
        "A &lt; B & C <D>"
    );
    assert_eq!(
        ui::strip_html_description("A concise guide (< 150 pages)"),
        "A concise guide (< 150 pages)"
    );
    assert_eq!(
        ui::strip_html_description("<p>Price < $10</p>"),
        "Price < $10"
    );
    assert_eq!(
        ui::strip_html_description("x < 5 and y > 2"),
        "x < 5 and y > 2"
    );
    assert_eq!(ui::strip_html_description("a<b"), "a<b");
    assert_eq!(ui::strip_html_description("a<b <p>hi</p>"), "a<b hi");

    // 6. Cmd+, (menu-preferences) works even with no library open.
    let mut rt = test_runtime((1100., 760.));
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
    let mut rt = test_runtime_with(s, (1100., 760.));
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
        !focus_within(&mut rt, "search"),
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
        focus_within(&mut rt, "search"),
        "plain Cmd+F must focus the library search box"
    );

    // 2a. set_library must NOT restore a dirty editor if the edited book was deleted.
    rt.update(|_, tx| tx.blur());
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

    // 3. set_library on same-library reload clears pending_refresh.
    rt.state.pending_refresh = true;
    rt.state.set_library(Library::open(&root).unwrap());
    assert!(
        !rt.state.pending_refresh,
        "same-library reload must clear pending_refresh"
    );
    assert!(!rt.state.flush_pending_refresh());

    // 4. Per-tab PrefsState dirty tracking: saving ConversionPrefs must not wipe unsaved AddingPrefs.
    rt.state.tools.prefs.loaded = false;
    rt.state.tools.prefs.adding.add_formats_to_existing = true;
    rt.state
        .mark_prefs_dirty(crate::prefs_ui::PrefsSection::Adding);
    rt.state.apply_update(
        Ok(crate::Update::ConversionPrefsSaved(
            "AZW3".into(),
            true,
            false,
        )),
        None,
    );
    let stale = crate::prefs_ui::LoadedPrefs::load(true);
    rt.state.apply_loaded_prefs(stale);
    assert!(
        rt.state.tools.prefs.adding.add_formats_to_existing,
        "unsaved AddingPrefs edit must survive ConversionPrefsSaved + PrefsLoaded"
    );
    assert!(rt.state.tools.prefs.adding_dirty);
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

    // 3. Repeating Open library cannot approve the prompt.
    let mut rt = test_runtime_with(s, (1100., 1600.));
    rt.frame(0.5);
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved".into());
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-open-library", tx));
    });
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    rt.update(|st, tx| {
        assert!(crate::trigger_native_menu(st, "menu-open-library", tx));
    });
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    discard_draft(&mut rt);
    assert!(rt.state.editor.is_none());

    // 4. trash-restore-all reports StatusLevel::Error when a trashed item fails to restore.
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
    click(rt, "metadata-discard-yes");
    assert!(rt.state.editor.is_none());
}

#[test]
fn desktop_controls_fit_small_and_regular_windows() {
    let (_dir, lib) = make_library(3);
    for (width, height) in [(780., 520.), (1119., 760.), (1120., 760.), (1440., 900.)] {
        let mut rt = test_runtime((width, height));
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
                        x >= previous - 0.5,
                        "{key} overlaps previous control at {width} ({x} < {previous})"
                    );
                }
                end = Some(x + w);
            }
        };
        check_row(&["add", "import-more", "refresh"]);
        check_row(&["toggle-theme", "toggle-shortcuts"]);
        let nav = rect("primary-nav");
        assert_eq!(
            nav[1],
            rect("toggle-theme")[1],
            "primary-nav alignment at {width}"
        );
        assert_eq!(
            nav[3],
            crate::theme::ACTION_HEIGHT,
            "primary-nav height at {width}"
        );
        for tab in ["segment0", "segment1", "segment2"] {
            assert_eq!(
                rect(tab)[1],
                nav[1] + 3.0,
                "{tab} inset alignment at {width}"
            );
            assert_eq!(
                rect(tab)[3],
                crate::theme::ACTION_HEIGHT - 6.0,
                "{tab} inset height at {width}"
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
        check(&mut rt, &["toggle-details-pane"]);
        rt.state.full_text = Some(Default::default());
        check(&mut rt, &["book-text-go"]);
        rt.state.full_text = None;
        rt.state.annotations = Some(crate::annotations::Pane::new(None));
        check(&mut rt, &["ann-go", "annotations-close"]);
        let scroll = find_element(&rt, "ann-scroll").unwrap();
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
    let mut rt = test_runtime_env(State::default(), (780., 520.), rune::Env::new(true, 1.));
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
    click(&mut rt, "text-hit-1-TXT");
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
    let mut rt = test_runtime_with(s, (780., 520.));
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
fn pass3a_command_keys_escape_and_welcome_recent_libraries() {
    let (_dir, lib_path) = make_library(3);

    // 1. Welcome screen shows recent libraries when populated, and 1180px uses single-row nav.
    let mut rt = test_runtime_with(
        State {
            recent_libraries: vec![lib_path.clone()],
            ..State::default()
        },
        (1180., 760.),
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
    assert!(!focus_within(&mut rt, "search"));

    rt.key(rune::KeyEvent {
        key: rune::Key::Command('f'),
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert!(
        focus_within(&mut rt, "search"),
        "Key::Command('f') must focus search input"
    );

    // 3. Escape works even while a library input is focused and closes open drawers.
    rt.state.conversion_visible = true;
    rt.state.saved_searches_open = true;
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
    click(&mut rt, "toggle-details-pane");
    assert!(!focus_within(&mut rt, "search"));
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

    // 3. Background trash_loader error must not clobber foreground saving_editor / pending_edit_book or busy label.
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

    // 4. catalogue::filter() preserves Details state when selected book stays unchanged.
    s.details_description_expanded = true;
    s.details_tags_expanded = true;
    s.conversion_visible = true;
    let selected_before = s.selected;
    s.filter();
    assert_eq!(s.selected, selected_before);
    assert!(s.details_description_expanded);
    assert!(s.details_tags_expanded);
    assert!(s.conversion_visible);

    // 5. set_library clears duplicate_groups.
    s.tools.duplicate_groups = Some(Vec::new());
    s.set_library(Library::open(&lib_path).unwrap());
    assert!(s.tools.duplicate_groups.is_none());

    // 6. step_edit across page boundary updates self.page.
    let last_on_page0 = s.library.as_ref().unwrap().books[s.matches[PAGE_SIZE - 1]].id;
    s.select(Some(last_on_page0));
    s.page = 0;
    s.edit();
    s.step_edit(1);
    assert_eq!(s.page, 1, "step_edit across page boundary must update page");
    s.editor = None;

    // 7. Empty full-text search query returns early without starting a job.
    let mut rt = test_runtime_with(s, (1100., 760.));
    rt.state.full_text = Some(Default::default());
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "book-text-query");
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

    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_tools();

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
    assert!(rt.find("reading-app-usb/segment0").is_none());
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

    let mut rt = test_runtime((1200., 860.));
    // ScrollArea hover updates use Tx::live_only while Combobox overlays mount/unmount during this
    // synthetic pointer sequence; disable the live-only heuristic for this Escape-routing test.
    rt.check_live_only(false);
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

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
    state.format = 2;

    // Switch to empty Library B.
    state.set_library(Library::open(&lib_b).unwrap());

    assert!(state.selected.is_none());
    assert!(state.attachments.is_none());
    assert!(state.format_change.is_none());
    assert!(!state.confirming_removal);
    assert!(!state.conversion_visible);
    assert_eq!(state.format, 0);

    let mut rt = test_runtime_with(state, (1200., 800.));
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
        composite_sort: None,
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
            .any(|s| s.contains("Reading shelf") && s.contains("Favorites")),
        "{summary:?}"
    );
    assert!(
        summary
            .iter()
            .any(|s| s.contains("Description") && s.contains("Title sort")),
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
    assert!(!state.cover_lightbox);
    assert!(!state.convert_target_combo.is_open());

    wait_cover(&mut state);
    let cover_b_id = state.cover.as_ref().unwrap().id();
    assert_ne!(
        cover_a_id, cover_b_id,
        "reveal_library_book must load Book B's cover instead of retaining Book A's"
    );
    assert_eq!(state.cover_natural_size, [72.0, 96.0]);

    let mut rt = test_runtime_with(state, (1200., 820.));
    rt.frame(0.5);
    let [_, _, width, height] = rt
        .elements()
        .iter()
        .find(|e| e.key.as_deref() == Some("cover-preview-trigger"))
        .unwrap()
        .rect;
    assert!(
        (height - width * 96. / 72.).abs() < 1.,
        "cover frame must fit Book B"
    );
}

#[test]
fn cover_lightbox_clears_when_cover_disappears_on_refresh() {
    let (_dir, lib_path) = make_library(1);
    let lib = Library::open(&lib_path).unwrap();
    let cover_path = lib_path.join(&lib.books[0].directory).join("cover.jpg");
    image::RgbImage::from_pixel(40, 60, image::Rgb([30, 60, 180]))
        .save(&cover_path)
        .unwrap();

    let mut state = State {
        images: Some(rune::ImageCache::new(std::sync::Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&lib_path).unwrap());
    for _ in 0..400 {
        if state.poll_cover_loaders() && state.cover.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(state.cover.is_some());
    state.cover_lightbox = true;

    std::fs::remove_file(&cover_path).unwrap();
    state.load_cover();
    for _ in 0..400 {
        if state.poll_cover_loaders() || !state.cover_lightbox {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        !state.cover_lightbox,
        "missing cover must clear cover_lightbox so native menus stay unlocked"
    );
}

#[test]
fn desktop_modal_and_background_refresh_guards_prevent_lockout_and_state_wipe() {
    let (_dir, lib_path) = make_library(1);
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());

    // Opening cover lightbox is ignored while a background job is running.
    state.busy = true;
    state.open_cover_lightbox();
    assert!(!state.cover_lightbox);
    state.busy = false;

    // Stale wireless rename clears the in-progress status banner.
    state.set_info("Renaming wireless device…");
    state.apply_update(
        Ok(crate::Update::WirelessRenamed(999, "Ghost".into())),
        None,
    );
    assert!(state.message.is_empty());

    // Active Tools check report defers background wireless refresh while Tools is open,
    // and closing Tools clears it so pending refreshes are never permanently blocked.
    state.tools_visible = true;
    state.tools.check_report = Some(bindery_catalogue::check::Report::default());
    assert!(state.should_defer_background_refresh());
    state.close_tools();
    assert!(!state.should_defer_background_refresh());
    assert!(state.tools.check_report.is_none());
}

#[test]
fn background_device_filter_and_page_scan_defer_during_editor_and_modals() {
    let (dir, lib_path) = make_library(2);
    let volume = dir.path().join("Reader");
    fs::create_dir(&volume).unwrap();
    let lib = Library::open(&lib_path).unwrap();
    let book_a = lib.books[0].id;
    let book_b = lib.books[1].id;
    let title_a = lib.books[0].title.clone();
    let title_b = lib.books[1].title.clone();

    let dev_book = |id: i64, title: &str| bindery_devices::DeviceBook {
        title: title.into(),
        authors: vec![],
        path: format!("{title}.epub"),
        uuid: None,
        application_id: Some(id),
        kobo: None,
        collections: vec![],
    };

    let mut state = State::default();
    state.set_library(lib);
    state.devices.folder = Some(volume);
    state.devices.books = vec![dev_book(book_a, &title_a), dev_book(book_b, &title_b)];
    state.on_device_only = true;
    state.sync_on_device_filter();
    state.select(Some(book_a));
    assert_eq!(state.selected, Some(book_a));

    // Open Metadata Editor on book A; background device removal of book A must defer
    // re-filtering so the editor and selection stay intact until the editor closes.
    state.edit();
    assert!(state.editor.as_ref().is_some_and(|ed| ed.book_id == book_a));

    state.devices.books = vec![dev_book(book_b, &title_b)];
    state.sync_on_device_filter_background();
    assert!(state.pending_on_device_sync);
    assert_eq!(state.selected, Some(book_a));
    assert!(state.editor.as_ref().is_some_and(|ed| ed.book_id == book_a));

    // Once editor closes, flushing applies the deferred on-device filter cleanly.
    state.editor = None;
    assert!(state.flush_pending_on_device_sync());
    assert!(!state.pending_on_device_sync);
    assert_eq!(state.selected, Some(book_b));

    // Background page scan must defer while removal confirmation (or lightbox/popup) is active.
    state.on_device_only = false;
    state.query = TextEdit::new("pages:false");
    state.filter();
    state.select(Some(book_a));
    state.confirming_removal = true;
    state.pending_page_scan = Some(crate::PageScanLoaded {
        root: lib_path.canonicalize().unwrap(),
        pages: std::collections::BTreeMap::from([(book_a, vec!["120".into()])]),
    });
    assert!(!state.flush_pending_page_scan());
    assert_eq!(state.selected, Some(book_a));
    assert!(state.pending_page_scan.is_some());

    // Clearing the inline confirmation lets the pending page scan flush and re-filter.
    state.confirming_removal = false;
    assert!(state.flush_pending_page_scan());
    assert_eq!(state.selected, Some(book_b));

    // Hiding Book Details while attachments is open must not permanently block background flushes.
    state.details_visible = true;
    state.open_attachments();
    drain_job(&mut state);
    assert!(state.attachments.is_some());
    assert!(state.should_defer_background_filter());
    state.toggle_details_pane();
    assert!(!state.details_visible);
    assert!(!state.should_defer_background_filter());

    // calibre://switch-library-by-path/_hex_-.../ with trailing or extra leading slash decodes cleanly.
    let parsed_trail = crate::calibre_url::parse_calibre_url(
        "calibre://switch-library-by-path/_hex_-2f746d702f6c6962/",
    )
    .unwrap();
    assert_eq!(
        parsed_trail,
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/lib")
        }
    );
    let parsed_lead = crate::calibre_url::parse_calibre_url(
        "calibre://switch-library-by-path//_hex_-2f746d702f6c6962",
    )
    .unwrap();
    assert_eq!(parsed_lead, parsed_trail);
}

#[test]
fn round3_cmd_shift_d_with_open_convert_combo_does_not_lock_library_keys() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = test_runtime((1200., 820.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let first_id = rt.state.selected.unwrap();
    rt.state.conversion_visible = true;
    rt.invalidate();
    rt.frame(0.5);

    click(&mut rt, "convert-target-trigger");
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
    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

    click(&mut rt, "bulk-input-pubdate-picker");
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
    let mut rt = test_runtime((1200., 800.));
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
fn driver_labels_and_transports_avoid_raw_jargon() {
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
    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();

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

    // 3. On Repair, Escape dismisses repair settings before closing Tools.
    click(&mut rt, "library-settings");
    click(&mut rt, "edition-repair");
    rt.state
        .on_repair_settings_loaded(false, bindery_repair::decision::ModelStatus::NotInstalled);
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

    // 4. Back to maintenance returns via set_tab, and final Escape closes Tools.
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

    let mut rt = test_runtime((1200., 800.));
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
    click(&mut rt, "mounted-remove");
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
    let mut rt = test_runtime((900., 520.));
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
        let status_after = find_element(rt, status_key).unwrap().rect;
        assert!(
            (status_after[1] - status_before[1]).abs() < 0.5,
            "`{status_key}` should stay pinned during scroll: before={status_before:?} after={status_after:?}"
        );
    };

    // 1. Annotations screen
    rt.state.annotations = Some(crate::annotations::Pane::new(Some(book_id)));
    rt.state.set_error("Annotations status pinned.");
    assert_pinned_outside(&mut rt, "ann-scroll", "annotations-status");
    rt.state.annotations = None;

    // 2. Duplicates screen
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
    let mut rt = test_runtime((1200., 800.));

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

    // 2. Toggling convert-library off in Library closes conversion_visible cleanly.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.details_visible = true;
    rt.state.conversion_visible = true;
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "convert-library");
    assert!(!rt.state.conversion_visible);

    // 3. Clearing trash via set_trash clears confirm_empty_trash so Escape closes Tools directly.
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::Library);
    rt.state.tools.set_trash(vec![], vec![1]);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "trash-empty-start");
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
    click(&mut rt, "cat-delete");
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
    let mut rt = test_runtime((1200., 800.));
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

    // 2. Modified Shift+Escape is ignored on all full-screen views; plain Escape closes them.
    let mut shifted_esc = rune::KeyEvent::from(rune::Key::Escape);
    shifted_esc.mods.shift = true;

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
    assert!(
        !rt.state.busy,
        "closing unmodified annotations must not start a refresh job"
    );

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
    rt.key(shifted_esc);
    rt.frame(0.5);
    assert!(rt.state.editor.is_some());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.editor.is_none());
}

#[test]
fn round5_devices_stale_confirmations_and_xteink_collapse() {
    let (_dir, lib_path) = make_library(1);
    let device_dir = tempfile::tempdir().unwrap();
    fs::write(device_dir.path().join("one.epub"), b"epub1").unwrap();
    fs::write(device_dir.path().join("two.epub"), b"epub2").unwrap();

    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.devices.visible = true;
    rt.state.devices.storage_edit = Some(TextEdit::new("Stale"));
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
        rt.state.devices.storage_edit.is_none(),
        "set_mounted_folder -> clear_mounted_editors must clear storage_edit"
    );
    rt.state.devices.mounted_selected = Some(0);
    rt.invalidate();
    rt.frame(0.5);

    // 1. Arm mounted removal on Book One, then select Book Two -> confirmation clears and Escape closes Devices.
    click(&mut rt, "mounted-remove");
    assert!(rt.find("mounted-confirm-remove-box").is_some());

    click(&mut rt, "mounted-book-1");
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
    let xrect = find_element(&rt, "xteink-panel")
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
fn round6_hidden_details_attachments_escape_and_format_switch() {
    let (dir, lib_path) = make_library(1);
    let mut rt = test_runtime((1200., 1200.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.selected.unwrap();

    // 1. open_attachments closes convert_target_combo.
    rt.state.conversion_visible = true;
    rt.state
        .convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(rt.state.convert_target_combo.is_open());
    rt.state.open_attachments();
    drain_job(&mut rt.state);
    assert!(rt.state.attachments.is_some());
    assert!(!rt.state.convert_target_combo.is_open());

    // 2. toggle_details_pane hiding Details clears confirming_removal,
    //    format_change, and attachments.confirm.
    let mut att = crate::attachments::Pane::default();
    att.confirm = true;
    rt.state.attachments = Some(att);
    rt.state.conversion_visible = true;
    rt.state.confirming_removal = true;
    rt.state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path.clone(),
        id: book_id,
        fmt: "TXT".into(),
    });
    rt.state.toggle_details_pane();
    assert!(!rt.state.details_visible);
    assert!(!rt.state.confirming_removal);
    assert!(rt.state.format_change.is_none());
    assert!(
        rt.state.attachments.as_ref().is_some_and(|a| !a.confirm),
        "hiding Details must clear armed attachments.confirm"
    );

    // 3. Hidden Details sub-states must not swallow Escape when bulk_panel is open.
    if let Some(a) = rt.state.attachments.as_mut() {
        a.confirm = true;
    }
    rt.state.conversion_visible = true;
    rt.state.bulk_panel = Some(BulkPanel::Remove);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.bulk_panel.is_none(),
        "hidden Details sub-state must not swallow Escape meant for visible bulk_panel"
    );

    // 4. Clicking detail-formats dismisses an open convert_target_combo, and switching
    //    to a non-convertible format hides the conversion target combobox and shows the note.
    let djvu = dir.path().join("extra.djvu");
    fs::write(&djvu, b"AT&TFORM").unwrap();
    bindery_catalogue::attach_format(&lib_path, book_id, &djvu, true).unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.attachments = None;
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
    rt.state
        .convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(rt.state.convert_target_combo.is_open());
    rt.invalidate();
    rt.frame(0.5);

    let seg_key = format!("detail-formats/segments/#0/segment{non_conv_idx}");
    click(&mut rt, &seg_key);
    assert!(!rt.state.busy, "click must not pick a combobox option");
    assert!(
        !rt.state.convert_target_combo.is_open(),
        "clicking detail-formats must dismiss open convert_target_combo"
    );
    if rt.state.format != non_conv_idx {
        click(&mut rt, &seg_key);
    }
    assert_eq!(rt.state.format, non_conv_idx);
    assert!(rt.find("convert-target-trigger").is_none());
    assert!(rt.find("convert-disabled-note").is_some());
}

#[test]
fn round6_close_devices_and_kobo_noop_level() {
    let (_dir, lib_path) = make_library(1);
    let device_dir = tempfile::tempdir().unwrap();
    fs::write(device_dir.path().join("one.epub"), b"epub1").unwrap();

    let mut rt = test_runtime((1200., 800.));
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
    rt.state.devices.arm_xteink_test_confirm(true);
    rt.invalidate();
    rt.frame(0.5);

    click(&mut rt, "mounted-remove");
    assert!(rt.find("mounted-confirm-remove-box").is_some());

    rt.state.close_devices();
    assert!(!rt.state.devices.visible);
    assert!(rt.state.devices.storage_edit.is_none());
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
    assert!(!msg.is_empty());
    assert_eq!(level, crate::theme::StatusLevel::Info);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Configured,
        0,
        "Dune",
        "Sci-Fi",
    );
    assert!(!msg.is_empty());
    assert_eq!(level, crate::theme::StatusLevel::Info);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Remove,
        1,
        "Dune",
        "Sci-Fi",
    );
    assert!(msg.contains("Dune") && msg.contains("Sci-Fi"), "{msg}");
    assert_eq!(level, crate::theme::StatusLevel::Success);

    let (msg, level) = crate::device::kobo::shelf_edit_feedback(
        bindery_devices::kobo_shelves::Action::Configured,
        2,
        "Dune",
        "Sci-Fi",
    );
    assert!(msg.contains('2') && msg.contains("Dune"), "{msg}");
    assert_eq!(level, crate::theme::StatusLevel::Success);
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

    let mut rt = test_runtime((1200., 800.));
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
    let mut rt = test_runtime((1200., 800.));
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
fn round7_async_preference_save_updates_state_and_wireless_autostart() {
    let (_dir, lib_path) = make_library(1);
    let mut s = State::default();
    s.set_library(Library::open(&lib_path).unwrap());

    s.apply_update(Ok(crate::Update::WirelessAutostart(true)), None);
    assert!(!s.busy);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);

    // When library_device_connections launches a fresh wireless listener job, preserve busy status.
    s.devices.waker = Some(std::sync::Arc::new(|| {}));
    s.apply_update(Ok(crate::Update::WirelessAutostart(true)), None);
    assert!(s.busy);
    assert!(!s.message.is_empty());
    drain_job(&mut s);
    s.devices.disconnect();

    s.duplicate_review = Some(crate::duplicates::Batch::default());
    s.apply_update(Ok(crate::Update::ReplaceDuplicateFormats(true)), None);
    assert!(s.duplicate_review.as_ref().unwrap().replace);
    assert_eq!(s.message_level, crate::theme::StatusLevel::Success);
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
    let mut rt = test_runtime((1200., 800.));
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
    click(&mut rt, "duplicate-skip");
    drain_job(&mut rt.state);
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(
        rt.state.message_level,
        crate::theme::StatusLevel::Info,
        "all-skipped duplicate review must report StatusLevel::Info, got: {}",
        rt.state.message
    );
}

#[test]
fn round8_open_external_files_closes_transient_screens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    bindery_catalogue::create(&root).unwrap();
    let src = dir.path().join("alpha.txt");
    fs::write(&src, b"alpha body").unwrap();
    bindery_catalogue::import_file(&root, &src).unwrap();

    let mut rt = test_runtime((1180., 760.));
    rt.state.set_library(Library::open(&root).unwrap());

    // Open transient screens, tools, and devices, then trigger OS file open with a duplicate.
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.state.annotations = Some(crate::annotations::Pane::new(None));
    rt.state.tools_visible = true;
    rt.state.devices.visible = true;

    rt.state.import(vec![src]);
    assert!(rt.state.full_text.is_none());
    assert!(rt.state.annotations.is_none());
    assert!(!rt.state.tools_visible);
    assert!(!rt.state.devices.visible);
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
    s.convert_target_combo
        .step(rune_kit::ComboboxEvent::Toggle { current: None });
    assert!(s.convert_target_combo.is_open());
    s.set_library(Library::open(&lib_path).unwrap());
    assert!(!s.conversion_visible);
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

    // 1. Annotations import status levels and stale-root rejection.
    assert_eq!(
        crate::annotations::import_status_level(0),
        crate::theme::StatusLevel::Info
    );
    assert_eq!(
        crate::annotations::import_status_level(2),
        crate::theme::StatusLevel::Success
    );
    let mut rt = test_runtime((1180., 760.));
    rt.state.set_library(Library::open(&root).unwrap());
    rt.state.annotations = Some(crate::annotations::Pane::new(None));
    rt.state.apply_update(
        Ok(crate::Update::Annotations(
            dir.path().join("other-library"),
            vec![],
            Some(("Stale import".into(), crate::theme::StatusLevel::Success)),
            false,
        )),
        None,
    );
    assert!(
        rt.state.message.is_empty(),
        "stale-root Update::Annotations must be ignored"
    );
    rt.state.apply_update(
        Ok(crate::Update::Annotations(
            rt.state.root().unwrap(),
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
            "Imported 0 reader annotations.".into(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    rt.state.apply_update(
        Ok(crate::Update::ReaderAnnotations(
            Library::open(&root).unwrap(),
            vec![],
            "Imported 2 reader annotations.".into(),
            crate::theme::StatusLevel::Success,
        )),
        None,
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    rt.state.annotations = None;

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
    click(&mut rt, "manage-categories");
    click(&mut rt, "tools-cat-old");
    rt.key(rune::Key::Text("nonexistent-tag-round8".into()).into());
    rt.frame(0.5);
    click(&mut rt, "tools-cat-new");
    rt.key(rune::Key::Text("renamed-tag".into()).into());
    rt.frame(0.5);
    click(&mut rt, "cat-rename");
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
    click(&mut rt, "duplicate-stop");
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
    click(&mut rt, "duplicate-stop");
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

    let mut rt = test_runtime((1180., 760.));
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

    // 1. Scope badges reflect active view scope (On device, Current search, Virtual library, Entire library).
    let has_text = |rt: &rune::Runtime<State>, expected: &str| {
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some(expected))
    };
    let (ids, label) = rt.state.bulk_target_ids();
    assert_eq!(ids.len(), 1);
    assert_eq!(label, "On device (1)");
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::Catalogue);
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.matches_scope_label(), "On device (1)");
    assert!(has_text(&rt, "On device (1)"));

    rt.state.query = TextEdit::new(&first_book.title);
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.bulk_target_ids().1, "Current search (1)");
    assert!(has_text(&rt, "Current search (1)"));

    rt.state.query = TextEdit::new("");
    rt.state.on_device_only = false;
    rt.state.active_virtual_library = Some("Shortlist".into());
    rt.state.filter();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(
        rt.state.matches_scope_label(),
        "Virtual library “Shortlist” (3)"
    );
    assert!(has_text(&rt, "Virtual library “Shortlist” (3)"));
    rt.state.active_virtual_library = None;
    rt.state.close_tools();

    // 2. detail-send-device is disabled for an empty book (clicking does nothing).
    rt.state.on_device_only = false;
    rt.state.filter();
    rt.state.select(Some(empty_id));
    rt.state.details_visible = true;
    rt.state.clear_message();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "detail-send-device");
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

    let mut rt = test_runtime((1200., 800.));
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

    click(&mut rt, "save-to-disk");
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

    click(&mut rt, "save-to-disk");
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

    let mut rt = test_runtime((1200., 900.));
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
    click(&mut rt, "send");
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
    let mut rt = test_runtime((1200., 900.));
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
    click(&mut rt, "bulk-sr-regex");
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
    click(&mut rt, "bulk-sr-case");
    assert_eq!(rt.state.tools.bulk.sr_case_sensitive, !was_case);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "toggling sr_case_sensitive must clear stale sr_preview"
    );

    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    // Editing bulk-sr-search and bulk-sr-replace clears stale sr_preview.
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-sr-search");
    rt.key(rune::Key::Text("!".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "editing bulk-sr-search must clear stale sr_preview"
    );

    rt.state.tools.bulk.sr_search = TextEdit::new("Title");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-sr-replace");
    rt.key(rune::Key::Text("!".into()).into());
    rt.frame(0.5);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "editing bulk-sr-replace must clear stale sr_preview"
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
    let mut rt = test_runtime((1200., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state
        .devices
        .set_mounted_folder(empty_device.path().to_path_buf(), vec![], None);
    rt.state.show_devices();
    rt.invalidate();
    rt.frame(0.5);

    click(&mut rt, "mounted-update-metadata");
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
    click(&mut rt, "backup-library-metadata");
    assert!(
        !rt.state.busy && rt.state.message.is_empty(),
        "backup-library-metadata must be disabled on an empty library"
    );

    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "backup-library-metadata");
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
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
    let mut rt = test_runtime((1200., 800.));

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        find_element(rt, key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // 1. Empty library: repair-preview must be disabled under Selected scope.
    rt.state.set_library(Library::open(&empty_lib).unwrap());
    rt.state.open_tools();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "edition-repair");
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
    click(&mut rt, "edition-repair");
    assert!(
        !is_focusable(&rt, "repair-preview"),
        "repair-preview must be disabled when Selected book is None"
    );

    // Switch scope to Matching books (second segment of repair-scope) -> still 0 matches -> still disabled.
    let seg_rect = find_element(&rt, "repair-scope")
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
fn round10_bulk_selection_gating() {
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
    let mut rt = test_runtime((1200., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        find_element(rt, key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };

    // Case 0 (disconnected): More… -> Send to reader… is gated on has_formats.
    rt.state.selected_books.insert(empty1);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-more-actions");
    assert!(
        !rt.popup_menu()
            .expect("bulk more menu")
            .find("send-device")
            .expect("send-device item")
            .is_enabled()
    );
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    rt.state.selected_books.insert(txt_id);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-more-actions");
    assert!(
        rt.popup_menu()
            .expect("bulk more menu")
            .find("send-device")
            .expect("send-device item")
            .is_enabled()
    );
    rt.resolve_popup(None).unwrap();
    rt.frame(0.5);

    rt.state
        .devices
        .set_mounted_folder(device_dir.path().to_path_buf(), vec![], None);
    rt.state.devices.set_test_wireless_reader("Test Reader");

    // Case 1: Only format-less books selected.
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(empty1);
    rt.state.selected_books.insert(empty2);
    assert!(!rt.state.any_selected_book_has_formats());
    assert!(!rt.state.any_selected_book_convertible());
    rt.invalidate();
    rt.frame(0.5);

    assert!(!is_focusable(&rt, "bulk-convert-toggle"));
    assert!(!is_focusable(&rt, "bulk-send-device"));

    // Bulk More… menu disables embed and save when no selected book has formats.
    click(&mut rt, "bulk-more-actions");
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

    click(&mut rt, "bulk-more-actions");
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

    let mut rt = test_runtime((1200., 620.));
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
    fields.insert("tags".into(), "Fiction, Draft".into());
    bindery_catalogue::edit(&lib_path, book_id, &fields, None).unwrap();

    let mut rt = test_runtime((1200., 950.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.clear_fields_open = true;
    rt.state.tools.bulk.add_tags = TextEdit::new("Archive");
    rt.state.tools.bulk.remove_tags = TextEdit::new("Draft");
    rt.invalidate();
    rt.frame(0.5);

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        find_element(rt, key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .focusable
    };
    let can_focus_input = |rt: &mut rune::Runtime<State>, key: &str| {
        rt.update(|_, tx| tx.blur());
        rt.frame(0.5);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.5);
        focus_within(rt, key)
    };
    // Initially inputs and Pick… triggers are enabled, and remove_tags is in build_spec.
    for key in [
        "bulk-pick-toggle-publisher",
        "bulk-pick-toggle-series",
        "bulk-pick-toggle-languages",
        "bulk-pick-toggle-remove_tags",
    ] {
        assert!(is_focusable(&rt, key), "{key} should start enabled");
    }
    for key in [
        "bulk-input-publisher",
        "bulk-input-series",
        "bulk-input-languages",
        "bulk-input-add_tags",
        "bulk-input-remove_tags",
    ] {
        assert!(can_focus_input(&mut rt, key), "{key} should start enabled");
    }
    let (spec_before, summary_before) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert_eq!(spec_before.remove_tags, vec!["Draft".to_owned()]);
    assert!(summary_before.iter().any(|s| s.contains("Remove tags")));

    // Focus publisher so its inline suggestion tray renders, then check Clear checkboxes.
    rt.state.tools.bulk.focused_field = Some("publisher".into());
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-tray-publisher").is_some());

    click(&mut rt, "bulk-clear-publisher");
    click(&mut rt, "bulk-clear-series");
    click(&mut rt, "bulk-clear-languages");
    click(&mut rt, "bulk-clear-tags");
    assert!(rt.state.tools.bulk.clear_publisher);
    assert!(rt.state.tools.bulk.clear_series);
    assert!(rt.state.tools.bulk.clear_languages);
    assert!(rt.state.tools.bulk.clear_tags);

    for field in ["publisher", "series", "languages", "remove_tags"] {
        assert!(
            !can_focus_input(&mut rt, &format!("bulk-input-{field}")),
            "bulk-input-{field} must be disabled when cleared"
        );
        assert!(
            !is_focusable(&rt, &format!("bulk-pick-toggle-{field}")),
            "bulk-pick-toggle-{field} must be disabled when cleared"
        );
    }
    assert!(rt.find("bulk-tray-publisher").is_none());
    assert!(rt.find("bulk-tray-remove_tags").is_none());

    // Even if pick combos were open while Clear flags are set, has_open_popover() stays false
    // and close_field_picker() closes them cleanly.
    for field in ["publisher", "remove_tags"] {
        rt.state
            .tools
            .bulk
            .pick_combos
            .entry(field.into())
            .or_default()
            .step(rune_kit::ComboboxEvent::Toggle { current: None });
        assert!(
            !rt.state.tools.bulk.has_open_popover(),
            "cleared {field} picker must not report an open popover"
        );
        rt.state.tools.bulk.close_field_picker(field);
        assert!(
            !rt.state
                .tools
                .bulk
                .pick_combos
                .get(field)
                .is_some_and(rune_kit::ComboboxState::is_open)
        );
    }

    // Clear tags + Add tags is a supported replace-tags workflow; remove_tags is skipped in spec.
    assert!(can_focus_input(&mut rt, "bulk-input-add_tags"));
    let (spec_cleared, summary_cleared) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert!(spec_cleared.clear_tags);
    assert_eq!(spec_cleared.add_tags, vec!["Archive".to_owned()]);
    assert!(spec_cleared.remove_tags.is_empty());
    assert!(!summary_cleared.iter().any(|s| s.contains("Remove tags")));

    // Unchecking Clear checkboxes re-enables inputs, Pick… triggers, and spec entries.
    click(&mut rt, "bulk-clear-publisher");
    click(&mut rt, "bulk-clear-tags");
    assert!(!rt.state.tools.bulk.clear_publisher);
    assert!(!rt.state.tools.bulk.clear_tags);
    assert!(can_focus_input(&mut rt, "bulk-input-publisher"));
    assert!(is_focusable(&rt, "bulk-pick-toggle-publisher"));
    assert!(can_focus_input(&mut rt, "bulk-input-remove_tags"));
    assert!(is_focusable(&rt, "bulk-pick-toggle-remove_tags"));
    let (spec_after, _) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert_eq!(spec_after.remove_tags, vec!["Draft".to_owned()]);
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

    let mut rt = test_runtime((1200., 900.));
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

    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Disconnected: selected=book_a, checked={book_b} -> More… -> Send to reader… syncs selected to book_b.
    rt.state.select(Some(book_a));
    rt.state.selected_books.insert(book_b);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-more-actions");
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
    click(&mut rt, "bulk-send-device");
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
    click(&mut rt, "bulk-send-device");
    assert!(rt.state.devices.visible);
    assert_eq!(rt.state.selected, Some(book_a));
}

#[test]
fn round12_conversion_pdf_preset_segments_disabled_when_busy() {
    let (_dir, lib) = make_library(1);
    let mut rt = test_runtime((1100., 900.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.open_conversion_preferences();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !rt.state.tools.prefs.loaded {
        rt.state.poll_background_loads();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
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
            &format!("/pref-pdf-page-size/segment{i}")
        ));
    }
    click(&mut rt, "pref-pdf-page-size/segment1");
    assert_eq!(
        rt.state.tools.prefs.pdf_page_size,
        bindery_catalogue::conversion_preferences::PdfPageSize::A4
    );

    // Busy: all 3 preset segments are disabled and clicking segment2 does nothing.
    rt.state.busy = true;
    rt.invalidate();
    rt.frame(0.5);
    for i in 0..3 {
        assert!(
            !segment_focusable(&rt, &format!("/pref-pdf-page-size/segment{i}")),
            "pref-pdf-page-size/segment{i} must be disabled while busy"
        );
    }
    click(&mut rt, "pref-pdf-page-size/segment2");
    assert_eq!(
        rt.state.tools.prefs.pdf_page_size,
        bindery_catalogue::conversion_preferences::PdfPageSize::A4,
        "disabled PDF preset segment must ignore clicks while busy"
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

    let mut rt = test_runtime((1200., 950.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.invalidate();
    rt.frame(0.5);

    let is_focusable = |rt: &rune::Runtime<State>, key: &str| {
        find_element(rt, key)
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

    click(&mut rt, "bulk-autonumber-series");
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

    let mut rt = test_runtime((1200., 950.));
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

    click(&mut rt, "reset-bulk");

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
    click(&mut rt, "reset-bulk");
    assert!(
        rt.state.tools.bulk.tab == crate::bulk_edit::BulkTab::SearchReplace,
        "Clear fields must stay on the Search & replace tab"
    );
    assert!(rt.state.tools.bulk.sr_search.text.is_empty());
}

#[test]
fn responsive_780px_library_overlays_and_status_banner_stay_within_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();

    let long_seg = "unbreakable_narrow_layout_segment_0123456789abcdef0123456789abcdef";
    let long_title = format!("unbreakable_title_https://example.invalid/{long_seg}");
    let long_author = format!("unbreakable_author_{long_seg}");
    let long_desc = format!("https://example.invalid/description/{long_seg}");
    let long_identifier = format!("isbn:{long_seg}");
    let long_quote = format!("quote_{long_seg}_{long_seg}");
    let long_ann_note = format!("ann_note_{long_seg}_{long_seg}");
    let long_snippet = format!("snippet_https://example.invalid/fulltext/{long_seg}");
    let long_loc = "epubcfi(/6/42[chapter-19-very-long-xhtml-section-identifier-for-regression-testing]!/4/2/1:0,/4/2/1:245)";

    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: long_title.clone(),
            authors: vec![long_author],
            fields: [
                ("comments".to_owned(), long_desc.clone()),
                ("publisher".to_owned(), long_seg.to_owned()),
                ("series".to_owned(), long_seg.to_owned()),
                ("tags".to_owned(), long_seg.to_owned()),
                ("identifiers".to_owned(), long_identifier.clone()),
            ]
            .into_iter()
            .collect(),
            cover: None,
        },
        true,
    )
    .unwrap()
    .unwrap();
    let fmt_file = dir.path().join("book.txt");
    fs::write(&fmt_file, b"sample text").unwrap();
    bindery_catalogue::attach_format(&lib_path, book_id, &fmt_file, true).unwrap();

    let assert_key_within = |rt: &rune::Runtime<State>, key: &str| {
        let rect = find_element(rt, key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(
            rect[0] >= -1.0 && rect[0] + rect[2] <= 781.0 && rect[2] > 0.0,
            "{key} ({rect:?}) must stay within 780px"
        );
        rect
    };
    let assert_text_within = |rt: &rune::Runtime<State>, needle: &str, label: &str| {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
            .unwrap_or_else(|| panic!("missing text for {label} ({needle})"))
            .rect;
        assert!(
            rect[0] >= -1.0 && rect[0] + rect[2] <= 781.0,
            "{label} ({rect:?}) must stay within 780px"
        );
        rect
    };

    // 1. Welcome screen at 780x520 with 5 recent libraries (including long path) fits & scrolls.
    let recent: Vec<PathBuf> = (0..5)
        .map(|i| {
            if i == 0 {
                dir.path().join(long_seg).join(long_seg).join("Library")
            } else {
                lib_path.with_file_name(format!("Recent Library {i}"))
            }
        })
        .collect();
    let mut rt = test_runtime_with(
        State {
            recent_libraries: recent,
            ..State::default()
        },
        (780., 520.),
    );
    rt.frame(0.5);
    let pane = assert_key_within(&rt, "pane-welcome");
    let first_recent = assert_key_within(&rt, "welcome-recent-0");
    let last_before = assert_key_within(&rt, "welcome-recent-4");
    assert!(first_recent[1] >= pane[1]);
    rt.wheel(pane[0] + pane[2] * 0.5, pane[1] + pane[3] * 0.5, -400.);
    rt.frame(0.5);
    rt.frame(0.5);
    let last_after = assert_key_within(&rt, "welcome-recent-4");
    assert!(
        last_after[1] < last_before[1],
        "pane-welcome must scroll at 520px height"
    );

    // 2. Status banner wraps unbroken path, scrolls when tall, and pins dismiss button.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));
    let long_status = format!("Saved copy to /Volumes/ExternalDrive/{long_seg}/{long_seg}.epub");
    rt.state.message = long_status.clone();
    rt.state.message_level = crate::theme::StatusLevel::Success;
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, &long_status, "status banner message");
    let dismiss_center = rt.find("status/close").expect("missing status/close");
    let dismiss_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.key.as_deref() == Some("close")
                && dismiss_center.0 >= e.rect[0]
                && dismiss_center.0 <= e.rect[0] + e.rect[2]
                && dismiss_center.1 >= e.rect[1]
                && dismiss_center.1 <= e.rect[1] + e.rect[3]
        })
        .expect("missing status close element")
        .rect;
    assert!(
        dismiss_rect[0] >= -1.0
            && dismiss_rect[0] + dismiss_rect[2] <= 781.0
            && dismiss_rect[2] >= 20.0,
        "status/close ({dismiss_rect:?}) must stay within 780px"
    );

    rt.state.message = long_status.repeat(12);
    rt.invalidate();
    rt.frame(0.5);
    let banner = assert_key_within(&rt, "status-message");
    let message = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(&rt.state.message))
        .unwrap()
        .rect;
    assert!(message[1] >= banner[1] && message[3] > banner[3]);
    let dismiss_pos = rt.find("status/close").unwrap();
    rt.wheel(banner[0] + 10., banner[1] + 10., -800.);
    rt.frame(0.5);
    rt.frame(0.5);
    let end = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(&rt.state.message))
        .unwrap()
        .rect;
    assert!(end[1] + end[3] <= banner[1] + banner[3] + 1.);
    assert_eq!(rt.find("status/close"), Some(dismiss_pos));
    rt.state.clear_message();

    // 3. Library details pane: hero title, metadata tokens, description, footer, remove confirm, conversion S&R.
    rt.state.details_visible = true;
    rt.state.details_split = 0.55;
    rt.invalidate();
    rt.frame(0.5);
    let footer = assert_key_within(&rt, "catalogue-footer");
    let sel_all = assert_key_within(&rt, "select-all-books");
    assert!(sel_all[0] + sel_all[2] <= footer[0] + footer[2] + 1.0);
    for key in [
        "detail-author-0",
        "detail-series",
        "detail-publisher",
        "detail-tag-0",
    ] {
        assert_key_within(&rt, key);
    }
    let hero_rect = rt
        .elements()
        .into_iter()
        .filter(|e| e.text.as_deref() == Some(long_title.as_str()))
        .max_by(|a, b| a.rect[0].total_cmp(&b.rect[0]))
        .expect("details hero title")
        .rect;
    assert!(hero_rect[0] + hero_rect[2] <= 781.0);
    assert_text_within(&rt, &long_identifier, "details identifiers");
    assert_text_within(&rt, &long_desc, "details description");

    rt.state.details_split = 0.64;
    rt.state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path.clone(),
        id: book_id,
        fmt: "TXT".into(),
    });
    rt.invalidate();
    rt.frame(0.5);
    let box_rect = assert_key_within(&rt, "format-change-box");
    let confirm_rect = assert_key_within(&rt, "format-confirm");
    assert!(confirm_rect[0] + confirm_rect[2] <= box_rect[0] + box_rect[2] + 1.0);
    rt.state.format_change = None;

    // 4. Cover grid no-cover placeholder stays inside its card and 780px viewport.
    rt.state.cover_grid = true;
    rt.invalidate();
    rt.frame(0.5);
    let card_rect = assert_key_within(&rt, &format!("book-{book_id}"));
    let placeholder_rect = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text.as_deref() == Some(long_title.as_str())
                && e.rect[0] >= card_rect[0] - 1.0
                && e.rect[0] + e.rect[2] <= card_rect[0] + card_rect[2] + 1.0
        })
        .expect("cover grid placeholder title")
        .rect;
    assert!(placeholder_rect[2] <= 121.0 && placeholder_rect[0] + placeholder_rect[2] <= 781.0);
    rt.state.cover_grid = false;

    // 5. Metadata lookup diff card wraps within 780px.
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .expect("metadata editor")
        .test_set_lookup_diff(vec![(
            "publisher".into(),
            "Publisher".into(),
            "OldPublisherName".into(),
            long_seg.into(),
        )]);
    rt.invalidate();
    rt.frame(0.5);
    let title_rect = assert_key_within(&rt, "metadata-title");
    let save_rect = assert_key_within(&rt, "save");
    assert!(
        title_rect[0] + title_rect[2] <= save_rect[0] + 1.0,
        "metadata-title ({title_rect:?}) must not overlap save ({save_rect:?})"
    );
    assert_text_within(&rt, "→", "lookup diff text");
    rt.state.editor = None;

    // 6. Duplicate review long path, title, and author stay within 780px.
    let nested = dir.path().join(long_seg).join(long_seg);
    fs::create_dir_all(&nested).unwrap();
    let dup_file = nested.join(format!("dup_{long_seg} - author_{long_seg}.txt"));
    fs::write(&dup_file, "duplicate content").unwrap();
    let mut batch = crate::duplicates::Batch::default();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    batch.consider(&lib_path, &dup_file, None).unwrap();
    rt.state.duplicate_review = Some(batch);
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, &format!("dup_{long_seg}"), "duplicates title");
    assert_text_within(&rt, &format!("author_{long_seg}"), "duplicates author");
    assert_text_within(&rt, ".txt", "duplicates path");
    rt.state.duplicate_review = None;

    // 7. Annotations: long title, long CFI location, add heading/quote/note, and inline edit note key.
    let ann_id = bindery_catalogue::annotations::add(
        &lib_path,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id,
            format: "EPUB".into(),
            annot_type: "highlight".into(),
            highlighted_text: long_quote.clone(),
            notes: long_ann_note.clone(),
            location: long_loc.into(),
            color: "yellow".into(),
            ..Default::default()
        },
    )
    .unwrap()
    .id;
    rt.state.open_annotations(Some(book_id));
    drain_job(&mut rt.state);
    if let Some(a) = rt.state.annotations.as_mut() {
        a.add_open = true;
    }
    rt.invalidate();
    rt.frame(0.5);
    assert_key_within(&rt, "annotations-close");
    assert_key_within(&rt, &format!("ann-item-{ann_id}"));
    assert_key_within(&rt, &format!("ann-location-{ann_id}"));
    assert_text_within(&rt, "Add annotation to", "annotations add heading");
    assert_text_within(&rt, &long_quote, "annotations quote");
    assert_text_within(&rt, &long_ann_note, "annotations note");
    if let Some(a) = rt.state.annotations.as_mut() {
        a.add_open = false;
        a.editing = Some((ann_id, TextEdit::new("Edited note")));
    }
    rt.invalidate();
    rt.frame(0.5);
    assert_key_within(&rt, &format!("ann-edit-note-{ann_id}"));
    rt.state.annotations = None;

    // 8. Full-text search hit title & snippet stay within 780px.
    rt.state.full_text = Some(crate::full_text::Pane::default());
    rt.state
        .text_results(bindery_catalogue::full_text::Results {
            hits: vec![bindery_catalogue::full_text::Hit {
                book_id,
                format: "EPUB".into(),
                snippet: long_snippet.clone(),
            }],
            unreadable: 0,
        });
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, &long_title, "full-text hit title");
    assert_text_within(&rt, &long_snippet, "full-text snippet");
    rt.state.full_text = None;

    // 9. Narrow details conversion panel fits cleanly within 780px.
    let mut conv_rt = test_runtime((780., 900.));
    conv_rt.state.set_library(Library::open(&lib_path).unwrap());
    conv_rt.state.details_split = 0.72;
    conv_rt.state.conversion_visible = true;
    conv_rt.invalidate();
    conv_rt.frame(0.5);
    assert_key_within(&conv_rt, "convert-target-trigger");
    assert_key_within(&conv_rt, "open-conversion-prefs");
}

#[test]
fn responsive_780px_tools_and_devices_stay_within_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let lib_path = dir.path().join("lib");
    bindery_catalogue::create(&lib_path).unwrap();

    let long_seg = "unbreakable_tools_devices_segment_0123456789abcdef0123456789abcdef";
    let long_title = format!("unbreakable_title_{long_seg}");
    let long_url = format!("https://example.invalid/repair/{long_seg}");
    let long_note = format!("repair_note_{long_seg}");
    let long_reason = format!("repair_skipped_reason_{long_seg}");
    let long_query = format!("title:{long_seg}");
    let long_path = dir.path().join(long_seg).join(long_seg);
    let long_path_str = long_path.display().to_string();
    let long_filename = format!("reader_file_{long_seg}.epub");

    let book_id = bindery_catalogue::add_checked(
        &lib_path,
        None,
        &bindery_catalogue::Import {
            title: long_title.clone(),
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

    let assert_key_within = |rt: &rune::Runtime<State>, key: &str| {
        let rect = find_element(rt, key)
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect;
        assert!(
            rect[0] >= -1.0 && rect[0] + rect[2] <= 781.0 && rect[2] > 0.0,
            "{key} ({rect:?}) must stay within 780px"
        );
        rect
    };
    let assert_text_within = |rt: &rune::Runtime<State>, needle: &str, label: &str| {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
            .unwrap_or_else(|| panic!("missing text for {label} ({needle})"))
            .rect;
        assert!(
            rect[0] >= -1.0 && rect[0] + rect[2] <= 781.0,
            "{label} ({rect:?}) must stay within 780px"
        );
        rect
    };
    let mut rt = test_runtime((780., 640.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.select(Some(book_id));

    // 1. Tools: Catalogue, Bulk Edit (header, S&R preview, confirm card), Preferences, Maintenance,
    //    Saved searches, Virtual libraries, and Edition Repair all fit within 780px.
    rt.state.open_tools();
    rt.state.tools.set_tab(crate::tools::Tab::Catalogue);
    rt.invalidate();
    rt.frame(0.5);
    assert_key_within(&rt, "leave-catalogue");

    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_preview = vec![(book_id, long_title.clone(), long_url.clone())];
    rt.invalidate();
    rt.frame(0.5);
    assert_key_within(&rt, "bulk-editor-card");
    assert_text_within(&rt, &long_title, "bulk sr preview title");
    assert_text_within(&rt, "→", "bulk sr preview change");

    rt.state.tools.bulk.confirm = Some((
        vec![book_id],
        bindery_catalogue::bulk::BulkEdit::default(),
        vec![format!("Set publisher to {long_url}")],
    ));
    rt.invalidate();
    rt.frame(0.5);
    let confirm_card = assert_key_within(&rt, "bulk-confirm-card");
    let bullet_rect = assert_text_within(&rt, "• Set publisher to ", "bulk confirm bullet");
    assert!(bullet_rect[0] + bullet_rect[2] <= confirm_card[0] + confirm_card[2] + 1.0);
    rt.state.tools.bulk.confirm = None;

    rt.state.tools.prefs.loaded = true;
    rt.state.tools.prefs.calibre_dir = Some(long_path.clone());
    rt.state.tools.prefs.migrated_libraries = vec![long_path.join("CalibreLibrary")];
    click(&mut rt, "prefs-adding");
    assert_key_within(&rt, "pref-open-calibre-lib-0");
    assert_text_within(&rt, &long_path_str, "prefs calibre_dir description");

    click(&mut rt, "library-settings");
    rt.state.tools.set_recover_folder(Some(long_path));
    let mut report = bindery_catalogue::check::Report::new();
    let check_item_path = format!("{long_path_str}/missing_book.epub");
    report.insert(
        bindery_catalogue::check::REPORTS[0].0,
        vec![("Broken Book".into(), check_item_path.clone())],
    );
    rt.state.tools.check_report = Some(report);
    rt.state.tools.duplicate_groups = Some(vec![bindery_catalogue::bulk::DuplicateGroup {
        reason: "Matching title".into(),
        book_ids: vec![book_id],
    }]);
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, "Rebuild the library at ", "recover_confirmation");
    assert_text_within(&rt, &check_item_path, "check_report item");
    let dup_btn = assert_key_within(&rt, "dup-select-0");
    let dup_text = assert_text_within(&rt, &long_title, "duplicate group text");
    assert!(dup_text[0] + dup_text[2] <= dup_btn[0] + 1.0);

    rt.state.tools.open_saved_searches_tab("");
    rt.invalidate();
    rt.frame(0.5);
    let edit_search = assert_key_within(&rt, "edit-search-0");
    let search_query = assert_text_within(&rt, &long_query, "saved search query");
    assert!(search_query[0] + search_query[2] <= edit_search[0] + 1.0);

    rt.state.tools.open_virtual_libraries_tab("");
    rt.invalidate();
    rt.frame(0.5);
    let edit_vl = assert_key_within(&rt, "edit-vl-0");
    let vl_query = assert_text_within(&rt, &long_query, "virtual library query");
    assert!(vl_query[0] + vl_query[2] <= edit_vl[0] + 1.0);

    rt.state.tools.set_tab(crate::tools::Tab::Library);
    click(&mut rt, "edition-repair");
    assert_text_within(&rt, "Selected book: ", "repair setup scope");
    let mut rows = bindery_repair::preview_progress_with_model(
        &lib_path,
        &[book_id],
        bindery_repair::Mode::Merge,
        true,
        &std::sync::atomic::AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    rows[0].skipped = None;
    rows[0].title = long_title.clone();
    rows[0].changes.insert("publisher".into(), long_url.clone());
    rows[0].notes.push(long_note.clone());
    rt.state.test_set_repair_previews(rows);
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, &long_title, "repair preview title");
    assert_text_within(&rt, &long_url, "repair preview description");
    assert_text_within(&rt, &long_note, "repair preview note");

    let mut skipped_rows = bindery_repair::preview_progress_with_model(
        &lib_path,
        &[999_999],
        bindery_repair::Mode::Merge,
        true,
        &std::sync::atomic::AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    skipped_rows[0].skipped = Some(long_reason.clone());
    rt.state.test_set_repair_previews(skipped_rows);
    rt.invalidate();
    rt.frame(0.5);
    assert_text_within(&rt, &long_reason, "repair skipped reason");
    rt.state.close_tools();

    // 2. Devices: mounted folder (long storage name + rename + long book path + Kobo metadata/shelf +
    //    remove confirm) and wireless reader (long author + remove confirm) stay within 780px.
    let device_dir = dir.path().join("reader");
    fs::create_dir_all(&device_dir).unwrap();
    let kobo_profile = bindery_devices::drivers()
        .into_iter()
        .filter_map(|d| d.profile)
        .find(|p| p.config == "KOBOTOUCH")
        .expect("KOBOTOUCH profile");
    let mut kobo_meta = std::collections::BTreeMap::new();
    kobo_meta.insert("Publisher".into(), long_seg.into());
    rt.state.devices.set_mounted_folder(
        device_dir.clone(),
        vec![bindery_devices::DeviceBook {
            title: long_title.clone(),
            authors: vec!["Author".into()],
            path: format!("{long_seg}/{long_filename}"),
            uuid: None,
            application_id: None,
            collections: vec!["Favorites".into()],
            kobo: Some(Box::new(bindery_devices::kobo_catalogue::KoboBook {
                content_id: "file:///mnt/onboard/kobo.kepub.epub".into(),
                available_file: true,
                sideloaded: true,
                allows_shelves: true,
                metadata: kobo_meta,
            })),
        }],
        Some(crate::device::Mounted {
            name: "Extraordinarily Long Connected E-Reader Storage Destination Name".into(),
            profile: Box::new(kobo_profile),
            storage: bindery_devices::folder::Storage::Main,
        }),
    );
    rt.state.show_devices();
    rt.state.devices.storage_edit = Some(TextEdit::new("My E-Reader"));
    rt.state.devices.mounted_selected = Some(0);
    rt.state
        .devices
        .arm_test_mounted_remove(0, device_dir.join(long_seg).join(&long_filename));
    rt.state.devices.set_test_wireless_reader("TestReader");
    rt.state
        .devices
        .set_test_wireless_books(vec![bindery_devices::DeviceBook {
            title: long_title.clone(),
            authors: vec![format!("{long_seg}_{long_seg}")],
            path: long_filename,
            uuid: None,
            application_id: None,
            collections: vec![],
            kobo: None,
        }]);
    rt.state.devices.arm_test_wireless_delete(0);
    rt.invalidate();
    rt.frame(0.5);

    for key in [
        "mounted-storage-name",
        "mounted-save-name",
        "mounted-book-0",
        "reader-book-0",
        "kobo-shelf-name",
        "mounted-confirm-remove-box",
        "wireless-confirm-delete-box",
    ] {
        assert_key_within(&rt, key);
    }
    assert_text_within(&rt, "Favorites", "mounted collection badge");
    assert_text_within(&rt, long_seg, "kobo metadata value");
    assert_text_within(&rt, &long_title, "selected book title in devices");
    assert_text_within(&rt, "Remove “", "device remove confirm prompt");
    rt.state.devices.disconnect();
    rt.state.close_devices();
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

    let mut rt = test_runtime((1180., 760.));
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

    // 3. Queued files prompt a dirty metadata editor when flushed, stay queued
    // until the user finishes or discards editing, and then import cleanly.
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "field-0");
    rt.key(rune::Key::Text(" Edited".into()).into());
    rt.frame(0.5);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    rt.state.busy = true;
    rt.state.import(vec![fourth.clone()]);
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    rt.state.busy = false;
    assert!(rt.state.poll_background_loads());
    assert_eq!(rt.state.pending_external_files, vec![fourth]);
    assert!(!rt.state.busy);
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 4);

    // Discarding edits closes the editor and immediately imports the queued file.
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "metadata-discard-yes");
    assert!(rt.state.pending_external_files.is_empty());
    assert!(rt.state.busy);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 5);
}

#[test]
fn external_files_wait_for_duplicate_review() {
    let (dir, library) = make_library(0);
    let first = dir.path().join("First.txt");
    let second = dir.path().join("Second.txt");
    fs::write(&first, "first").unwrap();
    fs::write(&second, "second").unwrap();
    bindery_catalogue::import_file(&library, &first).unwrap();
    let mut rt = test_runtime((1100., 760.));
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
    let mut rt = test_runtime((1280., 820.));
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

    // 1. Cmd-click on row 2 checks book 2 without desyncing TableState selection from s.selected (id1).
    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
        cmd: true,
        ..Default::default()
    }));
    click(&mut rt, &format!("{row2}/title"));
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
    click(&mut rt, &format!("{row3}/title"));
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
    click(&mut rt, &format!("{row3}/title"));
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(
        rt.state.book_table.selected().collect::<Vec<_>>(),
        vec![row1.as_str()],
        "row click while busy must resync TableState selection to s.selected"
    );

    click(&mut rt, "book-table/header/rating");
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

#[test]
fn audit_regressions_annotations_attachments_and_prefs() {
    let (dir, lib_path) = make_library(1);
    let book_id = Library::open(&lib_path).unwrap().books[0].id;
    let ann_id = bindery_catalogue::annotations::add(
        &lib_path,
        &bindery_catalogue::annotations::NewAnnotation {
            book_id,
            format: "TXT".into(),
            annot_type: "highlight".into(),
            highlighted_text: "Original quote".into(),
            notes: "Initial note".into(),
            ..Default::default()
        },
    )
    .unwrap()
    .id;

    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Closing unmodified annotations keeps existing status message and starts no refresh job.
    rt.state.set_success("Keep this status.");
    rt.state.open_annotations(Some(book_id));
    assert!(rt.state.busy, "open_annotations must start load job");
    drain_job(&mut rt.state);
    rt.state.set_success("Keep this status.");
    click(&mut rt, "annotations-close");
    assert!(rt.state.annotations.is_none());
    assert!(!rt.state.busy);
    assert_eq!(rt.state.message, "Keep this status.");

    // 2. Editing an annotation trims surrounding whitespace and marks dirty so closing refreshes.
    rt.state.open_annotations(Some(book_id));
    assert!(rt.state.busy, "re-open_annotations must start load job");
    drain_job(&mut rt.state);
    click(&mut rt, &format!("ann-edit-{ann_id}"));
    rt.state.annotations.as_mut().unwrap().editing =
        Some((ann_id, TextEdit::new("  Trimmed note  ")));
    click(&mut rt, &format!("ann-edit-save-{ann_id}"));
    assert!(rt.state.busy, "ann-edit-save must start update job");
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.annotations.as_ref().unwrap().items[0].notes,
        "Trimmed note"
    );
    click(&mut rt, "annotations-close");
    assert!(rt.state.annotations.is_none());
    assert!(
        rt.state.busy,
        "closing modified annotations must refresh the library"
    );
    drain_job(&mut rt.state);

    // 3. Attachments: no-op/whitespace rename is disabled, and valid rename trims filename.
    bindery_catalogue::data_files::BookData::open(&lib_path, book_id)
        .unwrap()
        .add("notes.txt", &b"attachment body"[..], true)
        .unwrap();
    rt.state.open_attachments();
    assert!(rt.state.busy, "open_attachments must start load job");
    drain_job(&mut rt.state);
    click(&mut rt, "data-row-0-notes-txt");
    rt.state.attachments.as_mut().unwrap().name = TextEdit::new("  notes.txt  ");
    rt.invalidate();
    rt.frame(0.5);
    let rename_el = find_element(&rt, "data-rename").expect("data-rename button");
    assert!(
        !rename_el.focusable,
        "no-op trimmed rename must disable data-rename"
    );
    // Rename with surrounding spaces must enable button and trim the stored filename.
    rt.state.attachments.as_mut().unwrap().name = TextEdit::new("  renamed.txt  ");
    click(&mut rt, "data-rename");
    assert!(rt.state.busy, "valid rename must start rename job");
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.attachments.as_ref().unwrap().entries[0].name,
        "renamed.txt"
    );

    // 4. apply_loaded_prefs keeps newly opened library at the front of recent_libraries.
    let other_lib = dir.path().join("OtherLib");
    let loaded =
        crate::prefs_ui::LoadedPrefs::load(true).with_recent_libraries(vec![other_lib.clone()]);
    rt.state.apply_loaded_prefs(loaded);
    assert_eq!(
        rt.state.recent_libraries.first(),
        Some(&lib_path),
        "currently open library must stay first in recent_libraries"
    );
    assert!(rt.state.recent_libraries.contains(&other_lib));
}

#[test]
fn audit_regressions_tools_repair_selection_and_duplicates() {
    let (dir, lib_path) = make_library(2);
    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book_id = rt.state.library.as_ref().unwrap().books[0].id;
    let book_id_2 = rt.state.library.as_ref().unwrap().books[1].id;

    // 1. Tools: clicking Bulk edit tab in sidebar syncs custom columns; leaving Repair clears previews.
    bindery_catalogue::custom::create(
        &lib_path,
        "shelf",
        "Shelf",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_tools();
    rt.state.tools.bulk.custom_values.clear();
    click(&mut rt, "bulk-edit");
    assert!(
        rt.state.tools.bulk.custom_values.contains_key("#shelf"),
        "sidebar Bulk edit tab must sync custom columns"
    );

    click(&mut rt, "library-settings");
    click(&mut rt, "edition-repair");
    let rows = bindery_repair::preview_progress_with_model(
        &lib_path,
        &[book_id],
        bindery_repair::Mode::Merge,
        true,
        &std::sync::atomic::AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap();
    rt.state.test_set_repair_previews(rows);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("repair-apply").is_some());
    click(&mut rt, "bulk-edit");
    click(&mut rt, "library-settings");
    click(&mut rt, "edition-repair");
    assert!(
        rt.find("repair-apply").is_none(),
        "leaving Repair tab must clear stale repair previews"
    );
    rt.state.close_tools();

    // 2. reveal_library_book closes annotations; bulk_remove_selected clears last_checked.
    rt.state.annotations = Some(crate::annotations::Pane::new(Some(book_id)));
    rt.state.reveal_library_book(book_id_2);
    assert!(rt.state.annotations.is_none());
    assert_eq!(rt.state.selected, Some(book_id_2));

    rt.state.selected_books.insert(book_id);
    rt.state.last_checked = Some(book_id);
    rt.state.bulk_panel = Some(BulkPanel::Remove);
    rt.state.bulk_remove_selected();
    assert_eq!(rt.state.last_checked, None);
    drain_job(&mut rt.state);

    // 3. Emptying library trash when already emptied externally reports StatusLevel::Info.
    rt.state.open_tools();
    click(&mut rt, "library-settings");
    for _ in 0..400 {
        rt.state.poll_background_loads();
        rt.invalidate();
        rt.frame(0.5);
        if rt.find("trash-empty-start").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let trash_dir = lib_path.join(".caltrash");
    if trash_dir.exists() {
        fs::remove_dir_all(&trash_dir).unwrap();
    }
    click(&mut rt, "trash-empty-start");
    click(&mut rt, "trash-empty-yes");
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    rt.state.close_tools();

    // 4. Duplicate batch summary with pending duplicates does not say "Added 0 books.".
    let dup_file = dir.path().join("dup.txt");
    fs::write(&dup_file, b"dup body").unwrap();
    bindery_catalogue::import_file(&lib_path, &dup_file).unwrap();
    let batch = crate::duplicates::Batch::read(&lib_path, vec![dup_file]);
    assert_eq!(batch.pending.len(), 1);
    let summary = batch.summary();
    assert!(
        !summary.contains("Added 0 books"),
        "pending duplicate review summary must not claim 'Added 0 books.': {summary}"
    );
}

#[test]
fn top_bar_respects_titlebar_inset_before_chrome_insets_sync() {
    let mut rt = test_runtime_env(State::default(), (1180., 760.), rune::Env::default());
    let brand_left =
        |rt: &rune::Runtime<State>| find_element(rt, "header-brand").expect("header-brand").rect[0];
    rt.frame(0.0);
    assert!(
        (brand_left(&rt) - 20.0).abs() < 0.5,
        "without chrome insets, header-brand should start at default 20pt padding, got {}",
        brand_left(&rt)
    );

    // Simulate macOS initial launch: rune-host sets titlebar_inset() during window creation
    // before sync_chrome_core() populates chrome_insets().
    rt.core_mut().set_titlebar_inset(74.0);
    rt.frame(1.0);
    rt.frame(1.0);
    assert!(
        (brand_left(&rt) - 86.0).abs() < 0.5,
        "header-brand left edge must be at 74 + 12 = 86pt, got {}",
        brand_left(&rt)
    );

    // Entering full screen clears the inset back to 0.
    rt.core_mut().set_titlebar_inset(0.0);
    rt.frame(1.0);
    rt.frame(1.0);
    assert!(
        (brand_left(&rt) - 20.0).abs() < 0.5,
        "full-screen header-brand should return to 20pt padding, got {}",
        brand_left(&rt)
    );
}

#[test]
fn bulk_edit_custom_rating_and_enumeration_controls_and_escape() {
    let (_dir, lib_path) = make_library(2);
    bindery_catalogue::custom::create(
        &lib_path,
        "score",
        "Score",
        "rating",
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
        serde_json::json!({"enum_values": ["Unread", "Reading", "Done"]}),
    )
    .unwrap();

    let mut rt = test_runtime((1200., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let ids: Vec<i64> = rt
        .state
        .library
        .as_ref()
        .unwrap()
        .books
        .iter()
        .map(|b| b.id)
        .collect();
    rt.state.selected_books = ids.iter().copied().collect();
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Custom;
    rt.invalidate();
    rt.frame(0.5);

    // 1. Custom rating renders as Keep/Clear/1..5 star segmented control (0..=10 half-star storage).
    assert!(rt.find("bulk-custom-rating-#score").is_some());
    click(&mut rt, "bulk-custom-rating-#score/segment5");
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#score")
            .map(|t| t.text.as_str()),
        Some("8")
    );
    let cols = rt.state.library.as_ref().unwrap().custom_columns.clone();
    let (_, summary) = rt.state.tools.bulk.build_spec_with_columns(&cols);
    assert!(
        summary.iter().any(|s| s == "Set Score to 4★"),
        "custom rating summary should show stars: {summary:?}"
    );
    click(&mut rt, "bulk-custom-rating-#score/segment1");
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#score")
            .map(|t| t.text.as_str()),
        Some("0")
    );
    let (_, clear_summary) = rt.state.tools.bulk.build_spec_with_columns(&cols);
    assert!(
        clear_summary.iter().any(|s| s == "Clear Score"),
        "custom rating 0 should summarize as Clear: {clear_summary:?}"
    );
    click(&mut rt, "bulk-custom-rating-#score/segment5");

    // 2. Custom enumeration renders as Select with all enum_values; Escape closes popover first.
    assert!(rt.find("bulk-custom-enum-#status-trigger").is_some());
    click(&mut rt, "bulk-custom-enum-#status-trigger");
    assert!(rt.state.tools.bulk.has_open_popover());
    assert!(
        rt.find("bulk-custom-enum-#status-option-Reading").is_some(),
        "unused enumeration option 'Reading' must appear in Select popover"
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.tools_visible,
        "Escape must close open custom enum Select popover before closing Tools"
    );
    assert!(!rt.state.tools.bulk.has_open_popover());

    // Clicking Clear hides the enum Select and ignores any open custom_selects state; unchecking restores it.
    click(&mut rt, "bulk-custom-clear-#status");
    assert!(rt.state.tools.bulk.custom_clears.contains("#status"));
    assert!(rt.find("bulk-custom-enum-#status-trigger").is_none());
    assert!(!rt.state.tools.bulk.has_open_popover());
    click(&mut rt, "bulk-custom-clear-#status");
    assert!(!rt.state.tools.bulk.custom_clears.contains("#status"));
    assert!(rt.find("bulk-custom-enum-#status-trigger").is_some());

    // Pick "Reading" and apply both custom rating (8 = 4★) and enum ("Reading") to the DB.
    click(&mut rt, "bulk-custom-enum-#status-trigger");
    click(&mut rt, "bulk-custom-enum-#status-option-Reading");
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#status")
            .map(|t| t.text.as_str()),
        Some("Reading")
    );

    rt.state.preview_bulk_edit();
    rt.state.apply_bulk_edit();
    drain_job(&mut rt.state);
    for id in ids {
        let meta = bindery_catalogue::metadata(&lib_path, id).unwrap();
        assert_eq!(meta["#score"], serde_json::json!(8));
        assert_eq!(meta["#status"], serde_json::json!("Reading"));
    }
}

#[test]
fn audit_ui_dup_merge_saved_searches_escape_and_toolbar_padding() {
    let (dir, lib_path) = make_library(2);
    let dup_txt = dir.path().join("dup.txt");
    fs::write(&dup_txt, b"duplicate body").unwrap();
    let dup1 = bindery_catalogue::add(
        &lib_path,
        &dup_txt,
        &bindery_catalogue::Import {
            title: "Same Twin".into(),
            authors: vec!["Twin Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let dup2 = bindery_catalogue::add(
        &lib_path,
        &dup_txt,
        &bindery_catalogue::Import {
            title: "Same Twin".into(),
            authors: vec!["Twin Author".into()],
            ..Default::default()
        },
    )
    .unwrap();
    bindery_catalogue::saved::update(&lib_path, "Twins", Some("title:Twin")).unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Deleting the last saved search and reloading clears saved_searches_open; stale flag never swallows Escape.
    rt.state.saved_searches_open = true;
    bindery_catalogue::saved::update(&lib_path, "Twins", None).unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        !rt.state.saved_searches_open,
        "reloading with no saved searches must clear saved_searches_open"
    );

    // Even if saved_searches_open were somehow set with 0 saved searches, Escape must not consume it.
    rt.state.saved_searches_open = true;
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(
        rt.state.saved_searches_open,
        "invisible saved_searches_open must not be treated as a visible Escape target"
    );
    rt.state.saved_searches_open = false;

    // 2. "Select to merge" from Duplicate books clears active filters so duplicates are visible & selected.
    rt.state.query = TextEdit::new("Title 01");
    rt.state.filter();
    let visible_ids: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert!(!visible_ids.contains(&dup1) && !visible_ids.contains(&dup2));

    rt.state.open_tools();
    rt.state.tools.duplicate_groups = Some(vec![bindery_catalogue::bulk::DuplicateGroup {
        reason: "Exact title & author".into(),
        book_ids: vec![dup1, dup2],
    }]);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "dup-select-0");
    assert!(!rt.state.tools_visible);
    assert!(rt.state.query.text.is_empty());
    assert_eq!(rt.state.bulk_panel, Some(BulkPanel::Merge));
    assert!(rt.state.selected_books.contains(&dup1) && rt.state.selected_books.contains(&dup2));
    let revealed_ids: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert!(
        revealed_ids.contains(&dup1) && revealed_ids.contains(&dup2),
        "Select to merge must reveal hidden duplicate books in library matches"
    );

    // 3. top_bar_toolbar aligns with top_bar's 20pt edge padding when chrome insets are 0.
    rt.state.full_text = Some(Default::default());
    rt.invalidate();
    rt.frame(0.5);
    let els = rt.elements();
    let heading_left = els
        .iter()
        .find(|e| e.text.as_deref() == Some("Find in book text"))
        .expect("Find in book text headline")
        .rect[0];
    let close_rect = els
        .iter()
        .find(|e| e.key.as_deref() == Some("book-text-close"))
        .expect("book-text-close")
        .rect;
    assert!(
        (heading_left - 20.0).abs() < 0.5,
        "top_bar_toolbar leading control should start at 20pt when insets == 0, got {heading_left}"
    );
    assert!(
        ((close_rect[0] + close_rect[2]) - (1180.0 - 20.0)).abs() < 0.5,
        "top_bar_toolbar trailing control should end 20pt from right edge when insets == 0, got {:?}",
        close_rect
    );
}

#[test]
fn pass2_ui_audit_regressions() {
    let (dir, lib_path) = make_library(2);
    bindery_catalogue::custom::create(
        &lib_path,
        "read",
        "Read",
        "bool",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "score",
        "Score",
        "rating",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "half",
        "Half",
        "rating",
        false,
        serde_json::json!({"allow_half_stars": true}),
    )
    .unwrap();

    let lib = Library::open(&lib_path).unwrap();
    let id1 = lib.books[0].id;
    let id2 = lib.books[1].id;
    let djvu = dir.path().join("scan.djvu");
    fs::write(&djvu, b"AT&TFORM").unwrap();
    bindery_catalogue::attach_format(&lib_path, id1, &djvu, true).unwrap();
    bindery_catalogue::edit(
        &lib_path,
        id1,
        &BTreeMap::from([
            ("title".into(), "Zulu".into()),
            ("title_sort".into(), "   ".into()),
            ("#read".into(), "true".into()),
            ("#score".into(), "7".into()),
            ("#half".into(), "7".into()),
        ]),
        None,
    )
    .unwrap();
    bindery_catalogue::edit(
        &lib_path,
        id2,
        &BTreeMap::from([
            ("title".into(), "Alpha".into()),
            ("#read".into(), "false".into()),
            ("#score".into(), "4".into()),
            ("#half".into(), "6".into()),
        ]),
        None,
    )
    .unwrap();

    let mut rt = test_runtime((1200., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Sort::Title ignores whitespace-only title_sort and falls back to title ("Alpha" before "Zulu").
    rt.state.set_sort(Sort::Title, false);
    let ordered: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ordered, vec![id2, id1]);

    // 2. Switching detail-formats to a non-convertible format clears conversion_visible & focus guard.
    rt.state.select(Some(id1));
    let djvu_idx = rt
        .state
        .book()
        .unwrap()
        .formats
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case("DJVU"))
        .expect("djvu format");
    rt.state.format = 1 - djvu_idx;
    rt.state.conversion_visible = true;
    click(
        &mut rt,
        &format!("detail-formats/segments/#0/segment{djvu_idx}"),
    );
    assert!(!rt.state.conversion_visible);

    // 3. Tag Browser odd custom rating works when allow_half_stars is false (include & exclude)
    //    and retains half-star precision when allow_half_stars is true.
    rt.state.toggle_tag_filter("#score", "7");
    assert_eq!(rt.state.matches.len(), 1);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id,
        id1
    );
    rt.state.toggle_tag_filter("#score", "7"); // exclude
    assert_eq!(rt.state.matches.len(), 1);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id,
        id2
    );
    rt.state.tag_filters.clear();
    rt.state.toggle_tag_filter("#half", "7");
    assert_eq!(rt.state.matches.len(), 1);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id,
        id1
    );
    rt.state.tag_filters.clear();
    rt.state.filter();

    // 4. Tag Browser excludes non-category custom columns (like bool `#read`) and filters
    //    category columns by displayed labels (e.g. "★★★½" matches rating "7").
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("tb-sec-#read").is_none(),
        "bool custom column must not appear in Tag Browser"
    );
    rt.state.tag_browser_filter = TextEdit::new("★★★½");
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("tb-sec-#score").is_some());
    assert!(rt.find("tb-item-#score-0").is_some());
    assert!(rt.find("tb-item-#score-1").is_none());
    rt.state.tag_browser_filter = TextEdit::new("");

    // 5. Same-library reload clears stale format_change and confirming_removal prompts.
    rt.state.select(Some(id1));
    rt.state.format_change = Some(crate::attachments::FormatChange::Remove {
        root: lib_path.clone(),
        id: id1,
        fmt: "TXT".into(),
    });
    rt.state.confirming_removal = true;
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(rt.state.selected, Some(id1));
    assert!(rt.state.format_change.is_none());
    assert!(!rt.state.confirming_removal);

    // 6. Picker-opening File menu items keep a clean Metadata Editor open until a dialog completes.
    rt.state.edit();
    assert!(rt.state.editor.is_some());
    for cmd in [
        "menu-open-library",
        "menu-create-library",
        "menu-add-books",
        "menu-add-folder",
    ] {
        rt.update(|s, tx| assert!(crate::trigger_native_menu(s, cmd, tx)));
        assert!(
            rt.state.editor.is_some(),
            "{cmd} must not close a clean metadata editor before the picker completes"
        );
    }
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-refresh", tx)));
    assert!(rt.state.editor.is_none());
    drain_job(&mut rt.state);
}

#[test]
fn audit_desktop_regressions_conversion_bulk_pickers_annotations_and_columns() {
    let (dir, lib_path) = make_library(0);
    let f1 = dir.path().join("alpha.txt");
    let f2 = dir.path().join("beta.txt");
    fs::write(&f1, "Alpha original text").unwrap();
    fs::write(&f2, "Beta original text").unwrap();
    let id1 = bindery_catalogue::add(
        &lib_path,
        &f1,
        &bindery_catalogue::Import {
            title: "Zebra Book".into(),
            authors: vec!["Strunk & White".into()],
            fields: BTreeMap::from([("series".into(), "Series 1".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    let id2 = bindery_catalogue::add(
        &lib_path,
        &f2,
        &bindery_catalogue::Import {
            title: "Alpha Book".into(),
            authors: vec!["Ada North".into()],
            fields: BTreeMap::from([("series".into(), "Series 2".into())]),
            ..Default::default()
        },
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "genres",
        "Genres",
        "text",
        true,
        serde_json::json!({}),
    )
    .unwrap();

    let mut rt = test_runtime((1200., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. Convert & add replacing an existing format asks for confirmation AND archives old format to trash.
    rt.state.select(Some(id1));
    rt.state.request_conversion_replace("txt");
    assert!(matches!(
        rt.state.format_change,
        Some(crate::attachments::FormatChange::ConvertReplace { ext: "txt", .. })
    ));
    rt.state.finish_format_change();
    drain_job(&mut rt.state);
    assert!(
        bindery_catalogue::removed_formats(&lib_path)
            .unwrap()
            .contains(&(id1, "TXT".into())),
        "Convert & replace must archive replaced format to .caltrash/f/"
    );

    // 2. Bulk conversion reports missing source files instead of silent success.
    let lib_snap = Library::open(&lib_path).unwrap();
    let b2 = lib_snap.books.iter().find(|b| b.id == id2).unwrap();
    let b2_file = b2.file(&lib_path, &b2.formats[0]).unwrap();
    fs::remove_file(&b2_file).unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.selected_books.insert(id1);
    rt.state.selected_books.insert(id2);
    rt.state.bulk_convert_and_add("epub");
    drain_job(&mut rt.state);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
    assert!(
        rt.state.message.contains("1 error"),
        "missing file error was dropped: {}",
        rt.state.message
    );

    // 3. Multi-value Pick... comboboxes & Bulk Custom chips append instead of overwriting.
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.state.pick_metadata_choice("authors", "Ada North", true);
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("authors"),
        "Strunk && White & Ada North"
    );
    rt.state.editor = None;
    let appended =
        crate::metadata::merge_field_value("#genres", "Classic", "Favorites", true, false, false);
    assert_eq!(appended, "Classic, Favorites");

    // 4. Bulk Edit Auto-number series follows active sort order (descending Title) when books are checked.
    rt.state.order = Sort::Title;
    rt.state.sort_desc = true;
    rt.state.filter();
    let (target_ids, _) = rt.state.bulk_target_ids();
    assert_eq!(
        target_ids,
        vec![id1, id2],
        "descending Title order puts Zebra before Alpha"
    );

    // 5. Bulk Edit S&R preview reflects pending Basic tab Series = "Series 3" before Apply.
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.series = TextEdit::new("Series 3");
    rt.state.tools.bulk.sr_field = "series".into();
    rt.state.tools.bulk.sr_dest = Some("title".into());
    rt.state.tools.bulk.sr_search = TextEdit::new("Series 3");
    rt.state.tools.bulk.sr_replace = TextEdit::new("Lost Kingdom");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert_eq!(rt.state.tools.bulk.sr_preview.len(), 2);
    assert_eq!(rt.state.tools.bulk.sr_preview[0].2, "Lost Kingdom");
    assert_eq!(rt.state.tools.bulk.sr_preview[1].2, "Lost Kingdom");
}

#[test]
fn w3_bug_fixes_pending_external_editor_bulk_sr_enum_dedup_and_busy_guards() {
    let (dir, lib_path) = make_library(2);
    let incoming = dir.path().join("Incoming.txt");
    fs::write(&incoming, "External book dropped during edit").unwrap();

    let mut rt = test_runtime((1280., 1600.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 1. After "Keep editing" dismisses the discard prompt, Revert, undo-to-clean,
    //    and step_edit (Next/Previous) must NOT close the editor or flush pending files
    //    until the editor actually closes via Save or Discard.
    let first_id = rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id;
    let second_id = rt.state.library.as_ref().unwrap().books[rt.state.matches[1]].id;
    rt.state.select(Some(first_id));
    rt.state.edit();
    let orig_title = rt.state.editor.as_ref().unwrap().value("title").to_owned();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Edited Title".into());
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    rt.state.import(vec![incoming.clone()]);
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert_eq!(rt.state.pending_external_files, vec![incoming.clone()]);

    // User clicks "Keep editing".
    rt.state.editor.as_mut().unwrap().confirm_discard = false;

    // Undo back to clean: editor stays open, queued file stays deferred.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", orig_title);
    assert!(!rt.state.editor.as_ref().unwrap().is_dirty());
    assert!(!rt.state.flush_pending_external_files());
    assert!(rt.state.editor.is_some());
    assert_eq!(rt.state.pending_external_files, vec![incoming.clone()]);

    // Edit again and click Revert: editor stays open, queued file stays deferred.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Edited Again".into());
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());
    click(&mut rt, "revert-metadata");
    assert!(!rt.state.editor.as_ref().unwrap().is_dirty());
    assert!(!rt.state.flush_pending_external_files());
    assert!(rt.state.editor.is_some());
    assert_eq!(rt.state.pending_external_files, vec![incoming.clone()]);

    // Clean step_edit to Next book: editor stays open on second_id, file stays deferred.
    rt.state.step_edit(1);
    assert_eq!(rt.state.editor.as_ref().map(|e| e.book_id), Some(second_id));
    assert!(!rt.state.flush_pending_external_files());
    assert_eq!(rt.state.pending_external_files, vec![incoming.clone()]);

    // Dirty step_edit back to Previous book: saves second_id, opens first_id's clean editor,
    // poll_job must NOT destroy first_id's open editor.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Updated Second".into());
    rt.state.step_edit(-1);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.editor.as_ref().map(|e| e.book_id), Some(first_id));
    assert!(!rt.state.busy);
    assert_eq!(rt.state.pending_external_files, vec![incoming]);

    // Saving clean closes editor and immediately flushes the queued external import.
    rt.state.save_metadata();
    assert!(rt.state.editor.is_none());
    assert!(rt.state.pending_external_files.is_empty());
    assert!(rt.state.busy);
    drain_job(&mut rt.state);
    assert_eq!(rt.state.library.as_ref().unwrap().books.len(), 3);

    // 2. Bulk Edit S&R: switching into Search & Replace clears stale preview,
    //    and empty search text guards preview_bulk_sr with an error.
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_search = TextEdit::new("Title");
    rt.state.tools.bulk.sr_replace = TextEdit::new("Volume");
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(!rt.state.tools.bulk.sr_preview.is_empty());

    // Switch to Basic tab and back to Search & Replace via the segmented tabs control.
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-tabs/segments/#0/segment0");
    assert!(rt.state.tools.bulk.tab == crate::bulk_edit::BulkTab::Basic);
    click(&mut rt, "bulk-tabs/segments/#0/segment2");
    assert!(rt.state.tools.bulk.tab == crate::bulk_edit::BulkTab::SearchReplace);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "switching into Search & Replace from another tab must clear stale preview"
    );

    // Empty search guard clears any stale rows and sets error without starting a job.
    rt.state.tools.bulk.sr_preview = vec![(first_id, "Before".into(), "After".into())];
    rt.state.tools.bulk.sr_search = TextEdit::new("");
    rt.state.preview_bulk_sr();
    assert!(!rt.state.busy);
    assert!(rt.state.tools.bulk.sr_preview.is_empty());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

    // 3. Duplicate / empty enum_values deduplication in create_column and theme::enum_select_options.
    rt.state.tools.open_columns_tab();
    rt.invalidate();
    rt.frame(0.5);
    let opts = crate::theme::enum_select_options(
        &[
            "".into(),
            "None".into(),
            "Active".into(),
            "Active".into(),
            "Done".into(),
        ],
        "LegacyStatus",
        "None",
    );
    let ids: Vec<&str> = opts.iter().map(|o| o.id()).collect();
    let labels: Vec<&str> = opts.iter().map(|o| o.label()).collect();
    assert_eq!(ids, vec!["", "None", "Active", "Done", "LegacyStatus"]);
    assert_eq!(
        labels,
        vec!["(None)", "None", "Active", "Done", "LegacyStatus"]
    );
    let keep_opts = crate::theme::enum_select_options(
        &["Keep existing".into(), "A".into(), "".into(), "A".into()],
        "A",
        "Keep existing",
    );
    assert_eq!(keep_opts[0].id(), "");
    assert_eq!(keep_opts[0].label(), "(Keep existing)");
    assert_eq!(keep_opts.len(), 3);

    // Verify deduplicated enum Select options render cleanly in both Metadata Editor and Bulk Custom tab
    // even when a library's metadata.db contains raw duplicate or empty enum_values.
    bindery_catalogue::custom::create(
        &lib_path,
        "priority",
        "Priority",
        "enumeration",
        false,
        serde_json::json!({"enum_values": ["", "None", "High", "High", "Low"]}),
    )
    .unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.close_tools();
    rt.state.select(Some(first_id));
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "custom-#priority-trigger");
    click(&mut rt, "custom-#priority-option-High");
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#priority"), "High");
    rt.state.editor = None;
    rt.state.open_bulk_editor();
    click(&mut rt, "bulk-tabs/segments/#0/segment1");
    click(&mut rt, "bulk-custom-enum-#priority-trigger");
    click(&mut rt, "bulk-custom-enum-#priority-option-Low");
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#priority")
            .map(|t| t.text.as_str()),
        Some("Low")
    );

    // 4. Busy guards prevent state mutations while another job is in flight.
    rt.state.close_tools();
    rt.state.select(Some(first_id));
    rt.state.selected_books.insert(first_id);
    rt.state.bulk_panel = Some(BulkPanel::Convert);
    rt.state.edit();
    rt.state.busy = true;
    rt.state.clear_message();
    rt.state.bulk_convert_and_add("epub");
    assert_eq!(rt.state.bulk_panel, Some(BulkPanel::Convert));
    rt.state.step_edit(1);
    assert_eq!(rt.state.editor.as_ref().map(|e| e.book_id), Some(first_id));
    rt.state.save_metadata();
    assert!(rt.state.editor.is_some());
    rt.state.tools.bulk.sr_search = TextEdit::new("");
    rt.state.preview_bulk_sr();
    assert!(rt.state.message.is_empty());
    rt.state.busy = false;
    rt.state.editor = None;
}

#[test]
fn w3_calibre_919_parity_cli_bulk_autonumber_tag_browser_pages_identifiers_and_wireless_rename() {
    // 1. CLI --with-library, --with-library=, -h/--help, --version, and -- separator.
    let parse = |xs: &[&str]| parse_cli_args(xs.iter().map(OsString::from));
    let parse_exit = |xs: &[&str]| crate::parse_cli_exit(xs.iter().map(OsString::from));
    assert_eq!(
        parse(&["--with-library", "/tmp/calibre-lib", "book.epub"]),
        (
            Some(OsString::from("/tmp/calibre-lib")),
            vec![PathBuf::from("book.epub")]
        )
    );
    assert_eq!(
        parse(&["--with-library=/tmp/calibre-lib2", "a.pdf"]),
        (
            Some(OsString::from("/tmp/calibre-lib2")),
            vec![PathBuf::from("a.pdf")]
        )
    );
    assert_eq!(parse(&["-h"]), (None, vec![]));
    assert_eq!(
        parse(&["--", "-h", "--with-library", "x"]),
        (
            None,
            vec![
                PathBuf::from("-h"),
                PathBuf::from("--with-library"),
                PathBuf::from("x")
            ]
        )
    );
    assert_eq!(parse_exit(&["-h"]), Some(crate::CliExit::Help));
    assert_eq!(parse_exit(&["--help"]), Some(crate::CliExit::Help));
    assert_eq!(parse_exit(&["--version"]), Some(crate::CliExit::Version));
    assert_eq!(parse_exit(&["--with-library", "--help"]), None);
    assert_eq!(parse_exit(&["--", "--help"]), None);
    assert_eq!(parse_exit(&["--", "--version"]), None);

    // 2. Seed library for Bulk auto-number continuation, Tag Browser Identifiers & User Categories,
    //    Pages column/sort/details, and clickable Book Details identifiers.
    let (dir, lib_path) = make_library(0);
    let make_book = |name: &str, title: &str, fields: &[(&str, &str)]| {
        let f = dir.path().join(name);
        fs::write(&f, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &f,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Ada".into()],
                fields: fields
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id1 = make_book(
        "b1.txt",
        "Alpha",
        &[
            ("series", "Dune"),
            ("series_index", "3"),
            ("tags", "SciFi"),
            (
                "identifiers",
                "isbn:9780143127741, doi:10.1000/182, local:shelf-42, url:javascript:alert(1)",
            ),
        ],
    );
    let id2 = make_book(
        "b2.txt",
        "Beta",
        &[("tags", "History"), ("identifiers", "amazon:B012345678")],
    );
    let id3 = make_book("b3.txt", "Gamma", &[("tags", "Poetry")]);

    {
        let db = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES(?1, 0, 0, 'TXT', 5, 1)",
            [id1],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES(?1, 450, 0, 'TXT', 4, 0)",
            [id2],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO books_pages_link(book, pages, algorithm, format, format_size, needs_scan) VALUES(?1, 120, 0, 'TXT', 5, 0)",
            [id3],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES('user_categories', ?)",
            [serde_json::json!({
                "Favorites": [["SciFi", "tags", 0]]
            })
            .to_string()],
        )
        .unwrap();
    }
    // Sync metadata_db_prefs_backup.json via saved::update (just as Calibre/Bindery maintain it).
    bindery_catalogue::saved::update(&lib_path, "AllSciFi", Some("tags:=SciFi")).unwrap();

    let mut rt = test_runtime((1280., 840.));
    rt.state.set_library(Library::open(&lib_path).unwrap());

    // 3. Bulk Edit Auto-number series defaults series_start to None and continues after DB max (3 -> 4, 5).
    rt.state.selected_books.insert(id2);
    rt.state.selected_books.insert(id3);
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.series = TextEdit::new("Dune");
    rt.state.tools.bulk.auto_number_series = true;
    let (spec, summary) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert!(
        spec.series_start.is_none(),
        "default auto-number series must leave series_start=None for DB max continuation"
    );
    assert!(summary.iter().any(|s| s.contains("next index")));
    rt.state.preview_bulk_edit();
    rt.state.apply_bulk_edit();
    drain_job(&mut rt.state);
    let reloaded = rt.state.library.as_ref().unwrap();
    let idx_of = |id: i64| -> f64 {
        reloaded.books.iter().find(|b| b.id == id).unwrap().extra["series_index"][0]
            .parse()
            .unwrap()
    };
    assert_eq!(idx_of(id1), 3.0);
    assert_eq!(idx_of(id2), 4.0);
    assert_eq!(idx_of(id3), 5.0);

    // Explicit series_start still overrides auto-continuation.
    rt.state.tools.bulk.series_start.set_value(Some(10.0));
    let (explicit_spec, _) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert_eq!(explicit_spec.series_start, Some(10.0));
    rt.state.close_tools();
    rt.state.clear_selection();

    // 4. Tag Browser renders Identifiers & User categories sections and filters accurately.
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("tb-sec-identifiers").is_some());
    assert!(rt.find("tb-sec-user_categories").is_some());

    rt.state.toggle_tag_filter("identifiers", "isbn");
    assert_eq!(rt.state.matches.len(), 1);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id,
        id1
    );
    // Same-library reload preserves active identifiers filter.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        rt.state
            .tag_filters
            .contains_key(&("identifiers".into(), "isbn".into()))
    );
    rt.state.tag_filters.clear();

    rt.state.toggle_tag_filter("user_categories", "Favorites");
    assert_eq!(rt.state.matches.len(), 1);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[rt.state.matches[0]].id,
        id1
    );
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        rt.state
            .tag_filters
            .contains_key(&("user_categories".into(), "Favorites".into()))
    );
    rt.state.tag_filters.clear();
    rt.state.filter();
    rt.state.tag_browser_open = false;

    // 5. Pages column in table, Book Details, and Sort::Pages.
    assert!(rt.state.book_table.is_column_hidden("pages"));
    rt.state.toggle_list_column("pages");
    assert!(!rt.state.book_table.is_column_hidden("pages"));
    rt.state.set_sort(Sort::Pages, true);
    let ordered: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ordered, vec![id2, id3, id1]);
    rt.state.set_sort(Sort::Pages, false);
    let ordered_asc: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(ordered_asc, vec![id1, id3, id2]);

    rt.state.select(Some(id2));
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("450")),
        "Book Details must display positive page count"
    );

    // 6. Book Details clickable identifiers open https URLs and reject unsafe schemes.
    rt.state.select(Some(id1));
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("detail-identifiers").is_some());
    assert!(rt.find("detail-id-link-0").is_some());
    assert!(rt.find("detail-id-link-1").is_some());
    assert!(rt.find("detail-id-link-2").is_none()); // javascript: url must not become a link
    assert!(rt.find("detail-id-plain-0").is_some());
    click(&mut rt, "detail-id-link-0");
    click(&mut rt, "detail-id-link-1");
    let opened = rt.take_url_requests();
    assert_eq!(
        opened,
        vec![
            "https://dx.doi.org/10.1000/182",
            "https://www.worldcat.org/isbn/9780143127741",
        ]
    );
    let mut tx = rune::Tx::default();
    assert!(actions::open_external_url("https://example.com", &mut tx).is_ok());
    assert!(actions::open_external_url("http://example.com", &mut tx).is_ok());
    assert!(actions::open_external_url("mailto:a@example.com", &mut tx).is_err());
    assert!(actions::open_external_url("file:///etc/passwd", &mut tx).is_err());
    assert!(actions::open_external_url("javascript:alert(1)", &mut tx).is_err());

    // 7. Connected wireless device Rename UI & Escape dismissal.
    rt.state.devices.visible = true;
    rt.state.devices.set_test_wireless_reader("Old Reader");
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "wireless-rename");
    assert!(rt.find("wireless-rename-row").is_some());
    assert_eq!(
        rt.state
            .devices
            .wireless_rename
            .as_ref()
            .map(|e| e.text.as_str()),
        Some("Old Reader")
    );
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.devices.wireless_rename.is_none());
    assert!(
        rt.state.devices.visible,
        "Escape must dismiss wireless rename row before closing Devices pane"
    );
    let current_gen = rt.state.devices.wireless_generation();
    rt.state.apply_update(
        Ok(crate::Update::WirelessRenamed(
            current_gen.wrapping_add(1),
            "Stale Reader".into(),
        )),
        None,
    );
    assert_eq!(
        rt.state.devices.reader.as_deref(),
        Some("Old Reader"),
        "stale WirelessRenamed generation must be ignored"
    );
    rt.state.apply_update(
        Ok(crate::Update::WirelessRenamed(
            current_gen,
            "Living Room Kobo".into(),
        )),
        None,
    );
    assert_eq!(rt.state.devices.reader.as_deref(), Some("Living Room Kobo"));
    rt.state.devices.disconnect();
}

#[test]
fn calibre_921_tag_browser_hierarchy_sort_exact_match_and_user_categories() {
    let Some(cfg_dir) = run_isolated_config(
        "tests::calibre_921_tag_browser_hierarchy_sort_exact_match_and_user_categories",
        false,
    ) else {
        return;
    };

    // #17 + #38 item 4: exact_match protects all leading-dot text values (including ".5")
    // from Mode::Hierarchy (`=.`).
    assert_eq!(
        crate::catalogue::exact_match("tags", ".NET"),
        r#"tags:"~^\\.NET$""#
    );
    assert_eq!(
        crate::catalogue::exact_match("tags", ".5"),
        r#"tags:"~^\\.5$""#
    );
    assert_eq!(
        crate::catalogue::exact_match("tags", ".C++ (2025)"),
        r#"tags:"~^\\.C\\+\\+ \\(2025\\)$""#
    );
    assert_eq!(
        crate::catalogue::exact_match("tags", "SciFi"),
        r#"tags:"=SciFi""#
    );

    let (dir, lib_path) = make_library(0);
    bindery_catalogue::custom::create(
        &lib_path,
        "genre",
        "Genre",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "editor",
        "Editor",
        "text",
        true,
        serde_json::json!({"is_names": true}),
    )
    .unwrap();

    let add_book = |file: &str, title: &str, authors: &[&str], fields: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: authors.iter().map(|s| (*s).to_owned()).collect(),
                fields: fields
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };

    let id_a = add_book(
        "a.txt",
        "Alpha Book",
        &["Alice Zebra"],
        &[
            ("tags", "Fiction/SciFi, Fiction/Fantasy, .NET"),
            ("#genre", "Speculative > Hard SF"),
            ("#editor", "Alice Zebra"),
        ],
    );
    let id_b = add_book(
        "b.txt",
        "Beta Book",
        &["Zoe Adams"],
        &[
            ("tags", "Fiction/SciFi, Fiction"),
            ("#genre", "Speculative > Space Opera"),
            ("#editor", "Zoe Adams"),
        ],
    );
    let id_c = add_book(
        "c.txt",
        "Gamma Book",
        &["Zoe Adams"],
        &[
            ("tags", "History/Rome, NET"),
            ("#genre", "Nonfiction"),
            ("#editor", "Zoe Adams"),
        ],
    );

    // Populate metadata.db preferences directly and delete metadata_db_prefs_backup.json (#15, #33).
    {
        let db = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', ?)",
            [serde_json::json!(["tags", "#genre"]).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_hierarchy_separators', ?)",
            [serde_json::json!({"tags": "/", "#genre": " > "}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?)",
            [serde_json::json!({"Spotlight": [["Fiction/SciFi", "tags", 0]]}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('grouped_search_terms', ?)",
            [serde_json::json!({"all_people": ["authors"]}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('grouped_search_make_user_categories', ?)",
            [serde_json::json!(["all_people"]).to_string()],
        )
        .unwrap();
    }
    let backup = lib_path.join("metadata_db_prefs_backup.json");
    if backup.exists() {
        fs::remove_file(&backup).unwrap();
    }
    assert!(!backup.exists());

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.tag_browser_open = true;
    rt.state.tag_browser_expanded.insert("#genre".into());
    rt.state.tag_browser_expanded.insert("#editor".into());
    rt.state
        .tag_browser_expanded
        .insert("user_categories".into());

    // #33: user_categories & grouped_search_make_user_categories load from metadata.db without backup JSON.
    let uc_names: Vec<&str> = rt
        .state
        .all_extra_categories
        .user_categories
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert!(
        uc_names.contains(&"Spotlight") && uc_names.contains(&"all_people"),
        "expected both DB user_categories and grouped_search_make_user_categories, got {uc_names:?}"
    );
    rt.state.toggle_tag_filter("user_categories", "Spotlight");
    assert_eq!(rt.state.matches.len(), 2);
    rt.state.tag_filters.clear();
    rt.state.filter();

    // #17: Leading-dot tag `.NET` matches ONLY id_a via both Tag Browser and Book Details click.
    rt.state.toggle_tag_filter("tags", ".NET");
    let matched_ids = |s: &State| -> Vec<i64> {
        let lib = s.library.as_ref().unwrap();
        s.matches.iter().map(|&i| lib.books[i].id).collect()
    };
    assert_eq!(matched_ids(&rt.state), vec![id_a]);
    rt.state.tag_filters.clear();
    rt.state.filter_by_field("tags", ".NET");
    assert_eq!(rt.state.query.text, r#"tags:"~^\\.NET$""#);
    assert_eq!(matched_ids(&rt.state), vec![id_a]);
    rt.state.query = TextEdit::new("");
    rt.state.filter();

    // #15: Hierarchical queries & UI indentation + direct/aggregated counts + collapse toggle.
    let lib_ref = rt.state.library.as_ref().unwrap();
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "tags", "Fiction"),
        r#"tags:"=.Fiction""#
    );
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "tags", "Fiction/SciFi"),
        r#"tags:"=Fiction/SciFi""#
    );
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "#genre", "Speculative"),
        r#"#genre:"=.Speculative""#
    );

    // Filter by hierarchical parent "Fiction" matches both id_a and id_b (2 distinct books).
    rt.state.toggle_tag_filter("tags", "Fiction");
    assert_eq!(matched_ids(&rt.state), vec![id_a, id_b]);
    rt.state.tag_filters.clear();

    // Filter by synthetic parent "History" matches id_c and survives same-library reload.
    rt.state.toggle_tag_filter("tags", "History");
    assert_eq!(matched_ids(&rt.state), vec![id_c]);
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        rt.state
            .tag_filters
            .contains_key(&("tags".into(), "History".into())),
        "synthetic hierarchical parent filter must survive same-library reload"
    );
    rt.state.tag_filters.clear();

    // Filter by custom column `#genre` with custom separator `" > "`.
    rt.state.toggle_tag_filter("#genre", "Speculative");
    assert_eq!(matched_ids(&rt.state), vec![id_a, id_b]);
    rt.state.tag_filters.clear();
    rt.state.filter();

    // Render Tag Browser and verify indentation, direct/aggregated count ("1/2"), and collapse toggle.
    rt.invalidate();
    rt.frame(0.5);
    let elems = rt.elements();
    let find_text_rect = |needle: &str| {
        elems
            .iter()
            .find(|e| e.text.as_deref() == Some(needle))
            .map(|e| e.rect)
    };
    let fiction_rect = find_text_rect("Fiction").expect("Fiction parent row");
    let scifi_rect = find_text_rect("SciFi").expect("SciFi child row");
    assert!(
        scifi_rect[0] > fiction_rect[0],
        "child row SciFi (x={}) must be indented right of parent Fiction (x={})",
        scifi_rect[0],
        fiction_rect[0]
    );
    assert!(
        elems.iter().any(|e| e.text.as_deref() == Some("1/2")),
        "parent Fiction with 1 direct and 2 aggregated distinct books should show 1/2"
    );

    // Clicking the collapse toggle hides Fiction's children without toggling tag_filters.
    let fiction_toggle_key = elems
        .iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tb-toggle-tags-"))
                && e.label.as_deref() == Some("Collapse Fiction")
        })
        .and_then(|e| e.key.clone())
        .expect("Fiction collapse toggle");
    click(&mut rt, &fiction_toggle_key);
    assert!(
        rt.state.tag_filters.is_empty(),
        "collapsing a hierarchical parent must not toggle its filter"
    );
    assert!(
        !rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("SciFi")),
        "SciFi child must be hidden while Fiction is collapsed"
    );

    // Filtering Tag Browser expands matching branches automatically.
    rt.state.tag_browser_filter = TextEdit::new("scifi");
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("SciFi")),
        "Tag Browser filter must reveal matching collapsed descendants"
    );
    rt.state.tag_browser_filter = TextEdit::new("");
    rt.state.tag_browser_collapsed_nodes.clear();

    // #16: Tag Browser preserves Library::categories() author_sort ordering when sort_count == false.
    rt.state.tag_browser_sort_count = false;
    rt.invalidate();
    rt.frame(0.5);
    let author_order_default = |rt: &rune::Runtime<State>| {
        let mut author_rows: Vec<(f32, String)> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("tb-item-authors-"))
            })
            .map(|e| (e.rect[1], e.label.unwrap_or_default()))
            .collect();
        author_rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        author_rows
            .into_iter()
            .map(|(_, lbl)| lbl)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        author_order_default(&rt),
        vec!["Zoe Adams".to_owned(), "Alice Zebra".to_owned()],
        "default categories_sort_authors_by_name=false must sort authors by author_sort"
    );
    let editor_order = |rt: &rune::Runtime<State>| {
        let mut rows: Vec<(f32, String)> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("tb-item-#editor-"))
            })
            .map(|e| (e.rect[1], e.label.unwrap_or_default()))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, lbl)| lbl).collect::<Vec<_>>()
    };
    assert_eq!(
        editor_order(&rt),
        vec!["Zoe Adams".to_owned(), "Alice Zebra".to_owned()],
        "default categories_sort_authors_by_name=false must sort is_names columns by author_sort"
    );

    // Switching tweak categories_sort_authors_by_name = true orders by display name.
    fs::write(
        cfg_dir.join("tweaks.json"),
        serde_json::json!({"categories_sort_authors_by_name": true}).to_string(),
    )
    .unwrap();
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(
        author_order_default(&rt),
        vec!["Alice Zebra".to_owned(), "Zoe Adams".to_owned()]
    );
    assert_eq!(
        editor_order(&rt),
        vec!["Alice Zebra".to_owned(), "Zoe Adams".to_owned()]
    );
}

#[test]
fn calibre_921_bulk_search_replace_chained_presets_options_and_preview() {
    let Some(cfg_dir) = run_isolated_config(
        "tests::calibre_921_bulk_search_replace_chained_presets_options_and_preview",
        false,
    ) else {
        return;
    };

    let (dir, lib_path) = make_library(0);
    let add_book = |file: &str, title: &str, authors: &[&str], fields: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: authors.iter().map(|s| (*s).to_owned()).collect(),
                fields: fields
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };

    let id1 = add_book(
        "b1.txt",
        "the dune chronicle",
        &["Frank Herbert"],
        &[("identifiers", "doi:10.1000/draft-1, local:shelf-1")],
    );
    let id2 = add_book(
        "b2.txt",
        "a wizard of earthsea",
        &["Ursula Le Guin"],
        &[("identifiers", "doi:10.1000/draft-2")],
    );

    let mut rt = test_runtime((1280., 920.));
    rt.check_live_only(false);
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.invalidate();
    rt.frame(0.5);

    // 1. Configure Step 1: update doi identifier (src_ident + dst_ident) and save preset.
    rt.state.tools.bulk.sr_field = "identifiers".into();
    rt.state.tools.bulk.sr_dest = None;
    rt.state.tools.bulk.sr_src_ident = TextEdit::new("doi");
    rt.state.tools.bulk.sr_dst_ident = TextEdit::new("doi");
    rt.state.tools.bulk.sr_search = TextEdit::new("draft-");
    rt.state.tools.bulk.sr_replace = TextEdit::new("v2-");
    rt.state.tools.bulk.sr_preset_name = TextEdit::new("Normalize DOI");
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-sr-src-ident").is_some());
    assert!(rt.find("bulk-sr-dst-ident").is_some());

    rt.state.save_sr_preset();
    drain_job(&mut rt.state);
    assert!(cfg_dir.join("search_replace_queries.json").is_file());
    assert_eq!(rt.state.tools.bulk.sr_saved_queries.len(), 1);
    assert_eq!(
        rt.state.tools.bulk.sr_selected_preset.as_deref(),
        Some("Normalize DOI")
    );

    // Escape closes new Case transform select and Saved preset combobox before closing Tools.
    click(&mut rt, "bulk-sr-func-trigger");
    assert!(rt.state.tools.bulk.sr_replace_func_select.is_open());
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.tools_visible);
    assert!(!rt.state.tools.bulk.sr_replace_func_select.is_open());

    click(&mut rt, "bulk-sr-preset-trigger");
    assert!(rt.state.tools.bulk.sr_preset_combo.is_open());
    assert!(rt.state.tools.bulk.has_open_popover());
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(rt.state.tools_visible);
    assert!(!rt.state.tools.bulk.sr_preset_combo.is_open());

    // 2. Append saved preset into sequence, then add Step 2 (Title Case replace_func)
    //    and Step 3 ({template} source into tags with split_result).
    rt.state.append_selected_sr_preset();
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 1);

    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_dest = None;
    rt.state.tools.bulk.sr_search = TextEdit::new(".*");
    rt.state.tools.bulk.sr_replace = TextEdit::new("\\0");
    rt.state.tools.bulk.sr_regex = true;
    rt.state.tools.bulk.sr_replace_func = Some(bindery_catalogue::bulk::TitleCase::Title);
    rt.state.add_sr_step();
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 2);

    rt.state.tools.bulk.sr_field = "{template}".into();
    rt.state.tools.bulk.sr_dest = Some("tags".into());
    rt.state.tools.bulk.sr_template = TextEdit::new("{authors}, Featured");
    rt.state.tools.bulk.sr_search = TextEdit::new("(.*)");
    rt.state.tools.bulk.sr_replace = TextEdit::new("\\1");
    rt.state.tools.bulk.sr_regex = true;
    rt.state.tools.bulk.sr_replace_func = Some(bindery_catalogue::bulk::TitleCase::Upper);
    rt.state.tools.bulk.sr_split_result = true;
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-sr-template").is_some());
    rt.state.add_sr_step();
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 3);

    // 3. Multi-step preview exercises preview_search_replace_steps across all 3 touched fields.
    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert!(
        rt.state.tools.bulk.sr_preview.is_empty(),
        "multi-step preview populates sr_step_preview"
    );
    let fields_seen: std::collections::BTreeSet<&str> = rt
        .state
        .tools
        .bulk
        .sr_step_preview
        .iter()
        .map(|(_, f, _, _)| f.as_str())
        .collect();
    assert!(
        fields_seen.contains("identifiers")
            && fields_seen.contains("title")
            && fields_seen.contains("tags"),
        "expected multi-field preview across identifiers/title/tags, got {fields_seen:?}"
    );

    // Render full Search & Replace tab (with presets, sequence, and multi-step preview) at 780px width.
    let mut narrow = test_runtime((780., 640.));
    narrow.state = rt.state;
    narrow.invalidate();
    narrow.frame(0.5);
    assert!(narrow.find("bulk-sr-sequence").is_some());
    assert!(narrow.find("bulk-sr-preview-list").is_some());
    rt.state = narrow.state;

    // 4. Review & apply chained sequence to the library and verify every field mutation.
    rt.state.preview_bulk_edit();
    assert!(rt.state.tools.bulk.confirm.is_some());
    rt.state.apply_bulk_edit();
    drain_job(&mut rt.state);

    let lib = rt.state.library.as_ref().unwrap();
    let b1 = lib.books.iter().find(|b| b.id == id1).unwrap();
    let b2 = lib.books.iter().find(|b| b.id == id2).unwrap();
    assert_eq!(b1.title, "The Dune Chronicle");
    assert_eq!(b2.title, "A Wizard of Earthsea");
    assert!(
        b1.extra["identifiers"]
            .iter()
            .any(|v| v == "doi:10.1000/v2-1")
            && b1.extra["identifiers"].iter().any(|v| v == "local:shelf-1"),
        "src_ident/dst_ident must update doi while preserving other identifiers: {:?}",
        b1.extra["identifiers"]
    );
    assert!(
        b1.tags.contains(&"FRANK HERBERT".to_owned()) && b1.tags.contains(&"FEATURED".to_owned()),
        "{{template}} + Upper Case + split_result must split tags: {:?}",
        b1.tags
    );

    // 5. Saved presets reload from disk and delete cleanly.
    rt.state.tools.bulk.sr_saved_queries.clear();
    rt.state.tools.bulk.sr_saved_loaded = false;
    rt.state.tools.bulk.reload_sr_presets();
    assert_eq!(rt.state.tools.bulk.sr_saved_queries.len(), 1);
    rt.state.tools.bulk.sr_selected_preset = Some("Normalize DOI".into());
    rt.state.delete_sr_preset();
    drain_job(&mut rt.state);
    assert!(rt.state.tools.bulk.sr_saved_queries.is_empty());
    assert!(bindery_catalogue::bulk::load_search_replace_queries().is_empty());
}

#[test]
fn calibre_921_url_scheme_parsing_cli_and_dispatch() {
    use crate::{CalibreUrlAction, parse_calibre_url};

    // 1. Unit parser coverage for all 5 Calibre URL actions + percent & _hex_ decoding.
    assert_eq!(
        parse_calibre_url("calibre://show-book/_/42").unwrap(),
        CalibreUrlAction::ShowBook {
            library: None,
            book_ids: vec![42],
            virtual_library: None,
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://show-book/My%20Lib/42,43").unwrap(),
        CalibreUrlAction::ShowBook {
            library: Some("My Lib".into()),
            book_ids: vec![42, 43],
            virtual_library: None,
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://show-book/7").unwrap(),
        CalibreUrlAction::ShowBook {
            library: None,
            book_ids: vec![7],
            virtual_library: None,
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://book-details/_hex_4d79204c6962/15").unwrap(),
        CalibreUrlAction::BookDetails {
            library: Some("My Lib".into()),
            book_id: 15,
        }
    );
    assert_eq!(
        parse_calibre_url(
            "calibre://search/_?q=tags%3A%22%3DSciFi%22+and+rating%3A%3E3&vl=Top%20Reads"
        )
        .unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: r#"tags:"=SciFi" and rating:>3"#.into(),
            virtual_library: Some("Top Reads".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/My%20Lib?eq=746167733a3d5363694669").unwrap(),
        CalibreUrlAction::Search {
            library: Some("My Lib".into()),
            query: "tags:=SciFi".into(),
            virtual_library: None,
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://switch-library/Calibre%20Library").unwrap(),
        CalibreUrlAction::SwitchLibrary {
            library: "Calibre Library".into(),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://switch-library-by-path//tmp/My%20Lib").unwrap(),
        CalibreUrlAction::SwitchLibraryByPath {
            path: PathBuf::from("/tmp/My Lib"),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://switch-library-by-path/_hex_2f746d702f4c6962").unwrap(),
        CalibreUrlAction::SwitchLibraryByPath {
            path: PathBuf::from("/tmp/Lib"),
        }
    );
    assert!(parse_calibre_url("calibre://unknown-action/foo").is_err());
    assert!(parse_calibre_url("calibre://show-book/_/not-a-number").is_err());

    // 2. End-to-end dispatch across two libraries (`Lib One` and `Lib Two`).
    let work = tempfile::tempdir().unwrap();
    let lib1 = work.path().join("Lib One");
    let lib2 = work.path().join("Lib Two");
    bindery_catalogue::create(&lib1).unwrap();
    bindery_catalogue::create(&lib2).unwrap();

    let add = |root: &std::path::Path, file: &str, title: &str, tags: &str| {
        let p = work.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            root,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: [("tags".into(), tags.into())].into_iter().collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let b1 = add(&lib1, "one.txt", "Dune", "SciFi");
    let b2 = add(&lib1, "two.txt", "Foundation", "Classic");
    let _b3 = add(&lib2, "three.txt", "Odyssey", "Epic");
    bindery_catalogue::saved::update_virtual_library(&lib1, "OnlyClassic", Some("tags:=Classic"))
        .unwrap();

    let lib1_canon = lib1.canonicalize().unwrap();
    let lib2_canon = lib2.canonicalize().unwrap();

    // CLI args parse & queue calibre:// URL alongside startup args.
    let (cli_lib, cli_items) = parse_cli_args(
        [
            OsString::from("--library"),
            lib1_canon.as_os_str().to_owned(),
            OsString::from("calibre://search/_?q=tags%3A%22%3DSciFi%22"),
        ]
        .into_iter(),
    );
    assert_eq!(cli_lib, Some(lib1_canon.as_os_str().to_owned()));

    let mut state = State::default();
    state.set_library(Library::open(&lib1_canon).unwrap());
    state.queue_startup_files(cli_items);
    assert!(state.poll_background_loads());
    assert_eq!(state.query.text, r#"tags:"=SciFi""#);
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        b1
    );

    // book-details reveals hidden book and forces details_visible = true.
    state.details_visible = false;
    state.handle_calibre_url(&format!("calibre://book-details/_/{b2}"));
    assert_eq!(state.selected, Some(b2));
    assert!(state.details_visible);
    assert!(state.query.text.is_empty());

    // show-book with multiple IDs selects first and checks all listed IDs.
    state.handle_calibre_url(&format!("calibre://show-book/_/{b1},{b2}"));
    assert_eq!(state.selected, Some(b1));
    assert!(state.selected_books.contains(&b1) && state.selected_books.contains(&b2));

    // search with hex-encoded query + virtual library.
    state.handle_calibre_url("calibre://search/_?eq=466f756e646174696f6e&vl=OnlyClassic");
    assert_eq!(state.active_virtual_library.as_deref(), Some("OnlyClassic"));
    assert_eq!(state.query.text, "Foundation");
    assert_eq!(state.matches.len(), 1);

    // switch-library-by-path opens Lib Two.
    // Encode the entire native path as one segment, including the question
    // mark in Windows verbatim paths, so it cannot start a URL query.
    let mut switch = url::Url::parse("calibre://switch-library-by-path/").unwrap();
    switch
        .path_segments_mut()
        .unwrap()
        .push(lib2_canon.to_str().unwrap());
    assert_eq!(
        parse_calibre_url(switch.as_str()).unwrap(),
        CalibreUrlAction::SwitchLibraryByPath {
            path: lib2_canon.clone(),
        }
    );
    state.handle_calibre_url(switch.as_str());
    assert!(state.busy);
    drain_job(&mut state);
    assert_eq!(
        state.library.as_ref().map(|l| l.root.as_path()),
        Some(lib2_canon.as_path())
    );

    // show-book targeting Lib_One (underscore normalized recent library) switches back and selects b2.
    state.handle_calibre_url(&format!("calibre://show-book/Lib_One/{b2}"));
    assert!(state.busy);
    drain_job(&mut state);
    assert_eq!(
        state.library.as_ref().map(|l| l.root.as_path()),
        Some(lib1_canon.as_path())
    );
    assert_eq!(state.selected, Some(b2));

    // Dirty metadata editor defers incoming calibre:// URLs and prompts instead of losing edits.
    state.edit();
    state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved Edit".into());
    state.handle_calibre_url(&format!("calibre://show-book/_/{b1}"));
    assert!(state.editor.as_ref().unwrap().confirm_discard);
    assert_eq!(state.selected, Some(b2));
    assert_eq!(state.pending_calibre_urls.len(), 1);
}

#[test]
fn desktop_bugfix_file_uri_decoding_in_startup_and_open_files() {
    use crate::decode_file_uri;

    // Neither scheme length is guaranteed to land on a UTF-8 boundary.
    for path in ["日本語の本.epub", "/tmp/é道書.epub"] {
        assert!(crate::parse_calibre_url(path).is_err());
        assert!(decode_file_uri(path).is_none());
    }

    assert_eq!(
        decode_file_uri("file:///tmp/My%20Book.epub"),
        Some(PathBuf::from("/tmp/My Book.epub"))
    );
    assert_eq!(
        decode_file_uri("file://localhost/tmp/My%20Book.epub"),
        Some(PathBuf::from("/tmp/My Book.epub"))
    );
    assert_eq!(
        decode_file_uri("FILE://LOCALHOST/tmp/caf%C3%A9%2B1%20%232.epub?k=v#frag"),
        Some(PathBuf::from("/tmp/café+1 #2.epub"))
    );
    assert_eq!(
        decode_file_uri("file:///tmp/C++%20100%25.epub"),
        Some(PathBuf::from("/tmp/C++ 100%.epub"))
    );
    for rejected in [
        "file://example.com/tmp/book.epub",
        "file://192.168.1.5/share/book.epub",
        "file://127.0.0.1/tmp/book.epub",
        "file://user@localhost/tmp/book.epub",
        "file://localhost",
        "file://",
        "file:///tmp/bad%00.epub",
        "/tmp/plain-path.epub",
    ] {
        assert_eq!(decode_file_uri(rejected), None, "must reject {rejected}");
    }

    let (dir, lib_path) = make_library(0);
    let book_a = dir.path().join("My Book.txt");
    let book_b = dir.path().join("Café +1.txt");
    let book_c = dir.path().join("Open Event #3.txt");
    fs::write(&book_a, b"book a").unwrap();
    fs::write(&book_b, b"book b").unwrap();
    fs::write(&book_c, b"book c").unwrap();

    let uri_a = url::Url::from_file_path(&book_a).unwrap();
    let uri_b = url::Url::from_file_path(&book_b).unwrap();
    let uri_remote = format!("file://remote.example{}", uri_a.path());
    let uri_c = url::Url::from_file_path(&book_c).unwrap();
    let uri_b = format!("file://localhost{}", uri_b.path());

    // Startup queueing decodes local file:// URIs, queues calibre:// URLs, and drops remote hosts.
    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    state.queue_startup_files(vec![
        PathBuf::from(uri_a.as_str()),
        PathBuf::from(&uri_b),
        PathBuf::from(&uri_remote),
        PathBuf::from("calibre://search/_?q=title:test"),
    ]);
    assert_eq!(state.pending_external_files, vec![book_a, book_b]);
    assert_eq!(
        state.pending_calibre_urls,
        vec!["calibre://search/_?q=title:test".to_owned()]
    );
    assert!(state.poll_background_loads());
    drain_job(&mut state);
    assert_eq!(state.query.text, "title:test");
    assert_eq!(state.library.as_ref().unwrap().books.len(), 2);

    // Clear the startup search so the first imported book is selected before editing.
    state.query = TextEdit::new("");
    state.filter();
    // on_open_files (handle_open_files) rejects non-local remote hosts without touching dirty state.
    state.edit();
    state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved".into());
    state.handle_open_files(&[PathBuf::from(&uri_remote)]);
    assert!(!state.busy);
    assert!(state.pending_external_files.is_empty());
    assert!(!state.editor.as_ref().unwrap().confirm_discard);
    state.editor = None;

    // on_open_files decodes local percent-encoded file:// URIs and imports them.
    state.handle_open_files(&[PathBuf::from(uri_c.as_str()), PathBuf::from(&uri_remote)]);
    assert!(state.busy);
    drain_job(&mut state);
    assert_eq!(state.library.as_ref().unwrap().books.len(), 3);
}

#[test]
fn desktop_bugfix_chained_bulk_sr_edit_updates_in_place() {
    let (_dir, lib_path) = make_library(1);
    let mut rt = test_runtime((1280., 920.));
    rt.check_live_only(false);
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let orig_title = rt.state.library.as_ref().unwrap().books[0].title.clone();
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;

    // Step 1: prepend "A ", Step 2: append " Z".
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_mode = bindery_catalogue::bulk::ReplaceMode::Prepend;
    rt.state.tools.bulk.sr_search = TextEdit::new(".*");
    rt.state.tools.bulk.sr_replace = TextEdit::new("A ");
    rt.state.tools.bulk.sr_regex = true;
    rt.state.add_sr_step();

    rt.state.tools.bulk.sr_mode = bindery_catalogue::bulk::ReplaceMode::Append;
    rt.state.tools.bulk.sr_search = TextEdit::new(".*");
    rt.state.tools.bulk.sr_replace = TextEdit::new(" Z");
    rt.state.tools.bulk.sr_regex = true;
    rt.state.add_sr_step();
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 2);

    // Clicking Edit on Step 1 edits it in place without duplicating on Preview or Update.
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-sr-step-load-0");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(0));
    assert_eq!(rt.state.tools.bulk.sr_replace.text, "A ");
    rt.state.tools.bulk.sr_replace = TextEdit::new("B ");

    let collected = rt.state.tools.bulk.collect_sr_steps();
    assert_eq!(collected.len(), 2);
    assert_eq!(collected[0].replace, "B ");
    assert_eq!(collected[1].replace, " Z");

    // Narrow layout render while editing shows Cancel edit and Editing indicator cleanly.
    let mut narrow = test_runtime((780., 640.));
    narrow.state = rt.state;
    narrow.invalidate();
    narrow.frame(0.5);
    assert!(narrow.find("bulk-sr-cancel-edit").is_some());
    rt.state = narrow.state;

    rt.state.preview_bulk_sr();
    drain_job(&mut rt.state);
    assert_eq!(rt.state.tools.bulk.sr_step_preview.len(), 1);
    assert_eq!(
        rt.state.tools.bulk.sr_step_preview[0].3,
        format!("B {orig_title} Z")
    );

    // Saving back to sequence updates Step 1 in place (no duplicate Step 3).
    click(&mut rt, "bulk-sr-add-step");
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 2);
    assert_eq!(rt.state.tools.bulk.sr_steps[0].replace, "B ");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, None);
    assert!(rt.state.tools.bulk.sr_search.text.is_empty());

    // Reorder tracks sr_editing_step cleanly.
    click(&mut rt, "bulk-sr-step-load-0");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(0));
    click(&mut rt, "bulk-sr-step-down-0");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(1));
    assert_eq!(rt.state.tools.bulk.sr_steps[1].replace, "B ");
    click(&mut rt, "bulk-sr-step-up-1");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(0));
    assert_eq!(rt.state.tools.bulk.sr_steps[0].replace, "B ");

    // Cancel edit restores clean non-editing form without mutating step 0.
    rt.state.tools.bulk.sr_replace = TextEdit::new("UNSAVED ");
    click(&mut rt, "bulk-sr-cancel-edit");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, None);
    assert_eq!(rt.state.tools.bulk.sr_steps[0].replace, "B ");
    assert!(rt.state.tools.bulk.sr_search.text.is_empty());

    // Removing a preceding step shifts sr_editing_step; removing the edited step clears the form.
    click(&mut rt, "bulk-sr-step-load-1");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(1));
    click(&mut rt, "bulk-sr-step-del-0");
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 1);
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(0));
    click(&mut rt, "bulk-sr-step-del-0");
    assert!(rt.state.tools.bulk.sr_steps.is_empty());
    assert_eq!(rt.state.tools.bulk.sr_editing_step, None);
    assert!(rt.state.tools.bulk.collect_sr_steps().is_empty());

    // Apply while editing a step in place executes the edited step ONCE (never duplicates old + new).
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_mode = bindery_catalogue::bulk::ReplaceMode::Prepend;
    rt.state.tools.bulk.sr_search = TextEdit::new(".*");
    rt.state.tools.bulk.sr_replace = TextEdit::new("A ");
    rt.state.tools.bulk.sr_regex = true;
    rt.state.add_sr_step();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-sr-step-load-0");
    rt.state.tools.bulk.sr_replace = TextEdit::new("C ");
    rt.state.preview_bulk_edit();
    assert!(rt.state.tools.bulk.confirm.is_some());
    rt.state.apply_bulk_edit();
    drain_job(&mut rt.state);
    assert_eq!(
        rt.state.library.as_ref().unwrap().books[0].title,
        format!("C {orig_title}")
    );

    // Clear sequence & Clear fields reset editing state cleanly.
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-sr-step-load-0");
    assert_eq!(rt.state.tools.bulk.sr_editing_step, Some(0));
    click(&mut rt, "bulk-sr-steps-clear");
    assert!(rt.state.tools.bulk.sr_steps.is_empty());
    assert_eq!(rt.state.tools.bulk.sr_editing_step, None);
    assert!(rt.state.tools.bulk.collect_sr_steps().is_empty());
}

#[test]
fn desktop_bugfix_calibre_search_empty_hex_and_virtual_library_handling() {
    use crate::{CalibreUrlAction, parse_calibre_url};

    assert_eq!(
        parse_calibre_url("calibre://search/_?eq=&vl=Sci-Fi").unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: String::new(),
            virtual_library: Some("Sci-Fi".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/_?q=dune&evl=").unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: "dune".into(),
            virtual_library: Some(String::new()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/_?eq=&evl=").unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: String::new(),
            virtual_library: Some(String::new()),
        }
    );
    assert!(parse_calibre_url("calibre://search/_?eq=zz").is_err());
    assert!(parse_calibre_url("calibre://search/_?evl=abc").is_err());

    let (dir, lib_path) = make_library(0);
    let add = |file: &str, title: &str, tags: &str| {
        let p = dir.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: [("tags".into(), tags.into())].into_iter().collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id_scifi = add("a.txt", "Dune", "SciFi");
    let id_classic = add("b.txt", "Pride and Prejudice", "Classic");
    bindery_catalogue::saved::update_virtual_library(&lib_path, "Sci-Fi", Some("tags:=SciFi"))
        .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());

    // Empty eq= with valid vl= activates the VL and clears query.
    state.query = TextEdit::new("old query");
    state.handle_calibre_url("calibre://search/_?eq=&vl=Sci-Fi");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert!(state.query.text.is_empty());
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id_scifi
    );

    // Unknown non-empty vl= or evl= reports an error without mutating active VL, query, or UI state.
    state.query = TextEdit::new("Dune");
    state
        .tag_filters
        .insert(("tags".into(), "SciFi".into()), true);
    state.tools_visible = true;
    state.handle_calibre_url("calibre://search/_?q=Pride&vl=NoSuchVL");
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
    assert!(state.message.contains("NoSuchVL"));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert_eq!(state.query.text, "Dune");
    assert_eq!(state.tag_filters.len(), 1);
    assert!(state.tools_visible);

    state.clear_message();
    // "4d697373696e67" == "Missing"
    state.handle_calibre_url("calibre://search/_?q=Pride&evl=4d697373696e67");
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
    assert!(state.message.contains("Missing"));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert_eq!(state.query.text, "Dune");

    // Omitting vl clears any previously active VL.
    state.handle_calibre_url("calibre://search/_?q=Pride");
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.query.text, "Pride");
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id_classic
    );

    // Explicit empty vl= and evl= both clear any previously active VL.
    state.handle_calibre_url("calibre://search/_?eq=&vl=Sci-Fi");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    state.handle_calibre_url("calibre://search/_?q=Pride&vl=");
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.matches.len(), 1);

    state.handle_calibre_url("calibre://search/_?eq=&vl=Sci-Fi");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    state.handle_calibre_url("calibre://search/_?q=Pride&evl=");
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.matches.len(), 1);
}

#[test]
fn desktop_bugfix_dot_numeric_tag_and_custom_numeric_tag_queries() {
    let (dir, lib_path) = make_library(0);
    bindery_catalogue::custom::create(
        &lib_path,
        "rank",
        "Rank",
        "int",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "score",
        "Score",
        "float",
        false,
        serde_json::json!({}),
    )
    .unwrap();

    let add = |file: &str, title: &str, fields: &[(&str, &str)]| {
        let p = dir.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: fields
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id_dot5 = add(
        "a.txt",
        "Dot Five Book",
        &[("tags", ".5"), ("#rank", "5"), ("#score", "0.5")],
    );
    let id_five = add(
        "b.txt",
        "Five Book",
        &[("tags", "5"), ("#rank", "10"), ("#score", "1.5")],
    );

    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    let matched_ids = |s: &State| -> Vec<i64> {
        let lib = s.library.as_ref().unwrap();
        s.matches.iter().map(|&i| lib.books[i].id).collect()
    };

    let lib_ref = state.library.as_ref().unwrap();
    assert_eq!(
        crate::catalogue::exact_match("tags", ".5"),
        r#"tags:"~^\\.5$""#
    );
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "tags", ".5"),
        r#"tags:"~^\\.5$""#
    );
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "#rank", "5"),
        "#rank:=5"
    );
    assert_eq!(
        crate::catalogue::tag_query(lib_ref, "#score", ".5"),
        "#score:=.5"
    );

    // Tag Browser filter on ".5" matches ONLY the ".5" book, never the "5" book.
    state.toggle_tag_filter("tags", ".5");
    assert_eq!(matched_ids(&state), vec![id_dot5]);
    state.tag_filters.clear();

    // Book Details click (filter_by_field) on ".5" also matches ONLY the ".5" book.
    state.filter_by_field("tags", ".5");
    assert_eq!(matched_ids(&state), vec![id_dot5]);
    state.query = TextEdit::new("");
    state.filter();

    // Custom int and float columns compile as numeric equality queries in Tag Browser.
    state.toggle_tag_filter("#rank", "5");
    assert_eq!(matched_ids(&state), vec![id_dot5]);
    state.tag_filters.clear();
    state.toggle_tag_filter("#score", "1.5");
    assert_eq!(matched_ids(&state), vec![id_five]);
}

#[test]
fn desktop_bugfix_declined_calibre_url_cleared_on_keep_editing_and_escape() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let b1 = rt.state.library.as_ref().unwrap().books[0].id;
    let b2 = rt.state.library.as_ref().unwrap().books[1].id;
    rt.state.select(Some(b1));
    rt.state.edit();

    // 1. Keep editing clears pending_calibre_urls so Revert does not fire the declined URL.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Edited Draft".into());
    rt.state
        .handle_calibre_url(&format!("calibre://show-book/_/{b2}"));
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert_eq!(rt.state.pending_calibre_urls.len(), 1);
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "metadata-discard-no");
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(rt.state.pending_calibre_urls.is_empty());

    click(&mut rt, "revert-metadata");
    assert!(!rt.state.editor.as_ref().unwrap().is_dirty());
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.editor.as_ref().map(|e| e.book_id), Some(b1));
    assert_eq!(rt.state.selected, Some(b1));

    // 2. Escape dismissal clears pending_calibre_urls so Save does not fire the declined URL.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Saved Title".into());
    rt.state
        .handle_calibre_url(&format!("calibre://show-book/_/{b2}"));
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert_eq!(rt.state.pending_calibre_urls.len(), 1);
    rt.invalidate();
    rt.frame(0.5);
    rt.key(rune::Key::Escape.into());
    rt.frame(0.5);
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(rt.state.pending_calibre_urls.is_empty());

    rt.state.save_metadata();
    drain_job(&mut rt.state);
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.selected, Some(b1));
    assert_eq!(
        rt.state
            .library
            .as_ref()
            .unwrap()
            .books
            .iter()
            .find(|b| b.id == b1)
            .unwrap()
            .title,
        "Saved Title"
    );

    // 3. Approving Discard changes still dispatches the pending calibre:// URL on the next poll.
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Discard Me".into());
    rt.state
        .handle_calibre_url(&format!("calibre://show-book/_/{b2}"));
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "metadata-discard-yes");
    assert!(rt.state.editor.is_none());
    assert!(rt.state.poll_background_loads());
    assert_eq!(rt.state.selected, Some(b2));
}

#[test]
fn desktop_bugfix_template_sr_destination_resets_to_title_on_column_delete() {
    let (_dir, lib_path) = make_library(1);
    bindery_catalogue::custom::create(
        &lib_path,
        "notes",
        "Notes",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib_path).unwrap());
    state.open_bulk_editor();
    state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    state.tools.bulk.sr_field = "{template}".into();
    state.tools.bulk.sr_dest = Some("#notes".into());
    state.tools.bulk.sr_template = TextEdit::new("{title}!");
    state.tools.bulk.sr_search = TextEdit::new("(.*)");
    state.tools.bulk.sr_replace = TextEdit::new("\\1");
    state.tools.bulk.sr_regex = true;

    // Delete #notes and reload library -> sr_dest resets to Some("title"), not None.
    bindery_catalogue::custom::delete(&lib_path, "#notes").unwrap();
    state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(state.tools.bulk.sr_dest.as_deref(), Some("title"));
    assert_eq!(
        state.tools.bulk.current_sr_step().destination.as_deref(),
        Some("title")
    );

    // Preview, Review, and Add to sequence all work without destination desync error.
    state.preview_bulk_sr();
    assert!(state.busy, "preview must start cleanly: {}", state.message);
    drain_job(&mut state);
    assert_ne!(state.message_level, crate::theme::StatusLevel::Error);

    state.preview_bulk_edit();
    assert!(state.tools.bulk.confirm.is_some());
    state.tools.bulk.confirm = None;

    state.add_sr_step();
    assert_eq!(state.tools.bulk.sr_steps.len(), 1);
    assert_eq!(
        state.tools.bulk.sr_steps[0].destination.as_deref(),
        Some("title")
    );

    // Even if sr_dest is programmatically None under {template}, current_sr_step stays consistent.
    state.tools.bulk.sr_dest = None;
    assert_eq!(
        state.tools.bulk.current_sr_step().destination.as_deref(),
        Some("title")
    );

    // Non-template field still resets deleted custom column destination to None ("Same as search").
    bindery_catalogue::custom::create(
        &lib_path,
        "notes2",
        "Notes 2",
        "text",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    state.set_library(Library::open(&lib_path).unwrap());
    state.tools.bulk.sr_field = "title".into();
    state.tools.bulk.sr_dest = Some("#notes2".into());
    bindery_catalogue::custom::delete(&lib_path, "#notes2").unwrap();
    state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(state.tools.bulk.sr_dest, None);
}

#[test]
fn desktop_bugfix_hierarchical_virtual_parent_user_categories_counts_and_queries() {
    let (dir, lib_path) = make_library(0);
    let add = |file: &str, title: &str, tags: &str| {
        let p = dir.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            &lib_path,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: [("tags".into(), tags.into())].into_iter().collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id1 = add("a.txt", "Dune", "SciFi");
    let id2 = add("b.txt", "Book of the New Sun", "SciFi, Fantasy");
    let id3 = add("c.txt", "SPQR", "History");

    // 1. Default "." separator with virtual parent "Books" (no direct "Books" key).
    {
        let db = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', ?)",
            [serde_json::json!(["user_categories"]).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?)",
            [serde_json::json!({
                "Books.SciFi": [["SciFi", "tags", 0]],
                "Books.Fantasy": [["Fantasy", "tags", 0]],
            })
            .to_string()],
        )
        .unwrap();
    }

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.tag_browser_open = true;
    rt.state
        .tag_browser_expanded
        .insert("user_categories".into());

    assert_eq!(
        rt.state
            .all_extra_categories
            .hierarchical_counts
            .get(&("user_categories".into(), "books".into())),
        Some(&2),
        "virtual parent Books must count 2 distinct books, not 0 or 3"
    );
    assert_eq!(
        crate::catalogue::tag_query(
            rt.state.library.as_ref().unwrap(),
            "user_categories",
            "Books"
        ),
        r#""@Books":.true"#
    );

    rt.invalidate();
    rt.frame(0.5);
    let elems = rt.elements();
    let books_row = elems
        .iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tb-item-user_categories-"))
                && e.label.as_deref() == Some("Books")
        })
        .expect("Books sidebar row");
    let scifi_row = elems
        .iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tb-item-user_categories-"))
                && e.label.as_deref() == Some("SciFi")
        })
        .expect("SciFi user_categories child row");
    let books_rect = elems
        .iter()
        .find(|e| {
            e.text.as_deref() == Some("Books")
                && e.rect[1] >= books_row.rect[1] - 2.
                && e.rect[1] + e.rect[3] <= books_row.rect[1] + books_row.rect[3] + 2.
        })
        .expect("virtual parent Books text")
        .rect;
    let scifi_rect = elems
        .iter()
        .find(|e| {
            e.text.as_deref() == Some("SciFi")
                && e.rect[1] >= scifi_row.rect[1] - 2.
                && e.rect[1] + e.rect[3] <= scifi_row.rect[1] + scifi_row.rect[3] + 2.
        })
        .expect("child SciFi text")
        .rect;
    assert!(
        scifi_rect[0] > books_rect[0],
        "child SciFi (x={}) must be indented right of virtual parent Books (x={})",
        scifi_rect[0],
        books_rect[0]
    );
    assert!(
        elems.iter().any(|e| {
            e.text.as_deref() == Some("2")
                && e.rect[1] >= books_row.rect[1] - 2.
                && e.rect[1] + e.rect[3] <= books_row.rect[1] + books_row.rect[3] + 2.
        }),
        "virtual parent Books row must display distinct count 2"
    );

    let matched_ids = |s: &State| -> Vec<i64> {
        let lib = s.library.as_ref().unwrap();
        let mut ids: Vec<i64> = s.matches.iter().map(|&i| lib.books[i].id).collect();
        ids.sort();
        ids
    };
    rt.state.toggle_tag_filter("user_categories", "Books");
    assert_eq!(matched_ids(&rt.state), vec![id1, id2]);
    // Virtual parent filter survives same-library reload.
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert!(
        rt.state
            .tag_filters
            .contains_key(&("user_categories".into(), "Books".into()))
    );
    assert_eq!(matched_ids(&rt.state), vec![id1, id2]);
    // Second toggle excludes virtual parent Books -> only History book remains.
    rt.state.toggle_tag_filter("user_categories", "Books");
    assert_eq!(matched_ids(&rt.state), vec![id3]);
    rt.state.tag_filters.clear();

    // 2. Custom separator " > " for user_categories with virtual parent "Books".
    {
        let db = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_hierarchy_separators', ?)",
            [serde_json::json!({"user_categories": " > "}).to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?)",
            [serde_json::json!({
                "Books > SciFi": [["SciFi", "tags", 0]],
                "Books > Fantasy": [["Fantasy", "tags", 0]],
                "Other.History": [["History", "tags", 0]],
            })
            .to_string()],
        )
        .unwrap();
    }
    rt.state.set_library(Library::open(&lib_path).unwrap());
    assert_eq!(
        rt.state
            .all_extra_categories
            .hierarchical_counts
            .get(&("user_categories".into(), "books".into())),
        Some(&2)
    );
    assert!(
        !rt.state
            .all_extra_categories
            .hierarchical_counts
            .contains_key(&("user_categories".into(), "other".into())),
        "dot-separated name must not split when user_categories separator is ' > '"
    );
    rt.invalidate();
    rt.frame(0.5);
    let custom_elems = rt.elements();
    let custom_books_row = custom_elems
        .iter()
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tb-item-user_categories-"))
                && e.label.as_deref() == Some("Books")
        })
        .expect("custom-separator virtual parent Books row");
    assert!(
        custom_elems.iter().any(|e| {
            e.text.as_deref() == Some("2")
                && e.rect[1] >= custom_books_row.rect[1] - 2.
                && e.rect[1] + e.rect[3] <= custom_books_row.rect[1] + custom_books_row.rect[3] + 2.
        }),
        "custom-separator virtual parent Books row must display distinct count 2"
    );
    assert!(
        custom_elems.iter().any(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tb-item-user_categories-"))
                && e.label.as_deref() == Some("Other.History")
        }),
        "Other.History must remain a top-level user category under ' > ' separator"
    );
    rt.state.toggle_tag_filter("user_categories", "Books");
    assert_eq!(matched_ids(&rt.state), vec![id1, id2]);
    rt.state.tag_filters.clear();
    rt.state
        .toggle_tag_filter("user_categories", "Other.History");
    assert_eq!(matched_ids(&rt.state), vec![id3]);
}

#[test]
fn calibre_url_while_busy_prompts_never_ambushes_and_clear_message_reannounces() {
    let (_dir, lib_path) = make_library(3);
    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    let book1 = rt.state.library.as_ref().unwrap().books[0].id;
    let book2 = rt.state.library.as_ref().unwrap().books[1].id;
    let book3 = rt.state.library.as_ref().unwrap().books[2].id;

    // 1. Bug #11: clearing message clears last_announced_message so identical error re-announces.
    let mut tx = rune::Tx::default();
    rt.state.set_error("Enter a book title.");
    rt.state.sync_window(&mut tx);
    assert_eq!(rt.state.last_announced_message, "Enter a book title.");
    rt.state.clear_message();
    assert!(
        rt.state.last_announced_message.is_empty(),
        "clear_message must reset last_announced_message"
    );
    rt.state.set_error("Enter a book title.");
    rt.state.sync_window(&mut tx);
    assert_eq!(rt.state.last_announced_message, "Enter a book title.");

    // 2. Bug #4: calibre:// arriving while busy with dirty Metadata Editor prompts once busy clears,
    //    and clicking Revert clears the queued URL instead of ambushing the editor.
    rt.state.select(Some(book1));
    rt.state.edit();
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Unsaved Title".into());
    rt.state.busy = true;
    rt.state
        .handle_calibre_url(&format!("calibre://show-book/_/{book3}"));
    assert!(rt.state.pending_calibre_needs_prompt);
    assert!(!rt.state.editor.as_ref().unwrap().confirm_discard);

    rt.state.busy = false;
    assert!(rt.state.poll_background_loads());
    assert!(
        rt.state.editor.as_ref().unwrap().confirm_discard,
        "flush must show discard confirmation once busy clears on dirty editor"
    );
    assert!(!rt.state.pending_calibre_needs_prompt);

    // Clicking Revert clears the queued calibre:// URL and keeps the editor on book1.
    click(&mut rt, "revert-metadata");
    assert!(rt.state.pending_calibre_urls.is_empty());
    assert!(!rt.state.poll_background_loads());
    assert_eq!(rt.state.editor.as_ref().unwrap().book_id, book1);

    // 3. Bug #4: step_edit (Next) while a calibre:// prompt is pending must NOT ambush book2.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("title", "Saved Before Next".into());
    rt.state
        .handle_calibre_url(&format!("calibre://show-book/_/{book3}"));
    assert!(rt.state.editor.as_ref().unwrap().confirm_discard);
    assert!(!rt.state.pending_calibre_needs_prompt);
    rt.state.step_edit(1);
    drain_job(&mut rt.state);
    assert!(
        !rt.state.poll_background_loads(),
        "step_edit into clean next book must not be ambushed by queued calibre:// URL"
    );
    assert_eq!(rt.state.editor.as_ref().unwrap().book_id, book2);

    // 4. Discarding/closing the editor dispatches the pending calibre:// URL cleanly.
    click(&mut rt, "cancel");
    assert!(rt.state.editor.is_none());
    assert!(rt.state.poll_background_loads());
    assert_eq!(rt.state.selected, Some(book3));
}

#[test]
fn tag_browser_filters_non_category_columns_and_partitions_per_gui_prefs() {
    let Some(cfg) = run_isolated_config(
        "tests::tag_browser_filters_non_category_columns_and_partitions_per_gui_prefs",
        false,
    ) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();

    // Non-category columns (must be excluded from Tag Browser) + category columns (included).
    bindery_catalogue::custom::create(
        &lib,
        "notes",
        "Notes",
        "comments",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "flag", "Flag", "bool", false, serde_json::json!({}))
        .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "pages_c",
        "Custom Int",
        "int",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "weight",
        "Weight",
        "float",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "readdate",
        "Read Date",
        "datetime",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "comp_plain",
        "Plain Comp",
        "composite",
        false,
        serde_json::json!({"composite_template": "{title}", "make_category": false}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "comp_cat",
        "Cat Comp",
        "composite",
        false,
        serde_json::json!({"composite_template": "{authors}", "make_category": true}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "genre", "Genre", "text", false, serde_json::json!({}))
        .unwrap();

    let tags = [
        "Alpha", "Amber", "Beta", "Cedar", "Delta", "Echo", "Frost", "Gale", "Harbor", "Ivory",
    ];
    for (idx, tag) in tags.iter().enumerate() {
        let src = dir.path().join(format!("b{idx}.txt"));
        fs::write(&src, format!("content {idx}")).unwrap();
        bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: format!("Book {idx}"),
                authors: vec![format!("Author {idx}")],
                fields: BTreeMap::from([
                    ("tags".into(), (*tag).into()),
                    ("publisher".into(), format!("Pub {idx}")),
                    ("#notes".into(), "<p>Secret note</p>".into()),
                    ("#flag".into(), "true".into()),
                    ("#pages_c".into(), "42".into()),
                    ("#weight".into(), "1.5".into()),
                    ("#readdate".into(), "2025-01-01".into()),
                    ("#genre".into(), format!("Genre {idx}")),
                ]),
                cover: None,
            },
        )
        .unwrap();
    }

    // Configure gui.json: first-letter partitioning above 5 items, merge buckets < 3, skip publisher.
    fs::write(
        cfg.join("gui.json"),
        r#"{
            "tags_browser_partition_method": "first letter",
            "tags_browser_collapse_at": 5,
            "tags_browser_collapse_fl_at": 3,
            "tag_browser_dont_collapse": ["publisher"]
        }"#,
    )
    .unwrap();

    let mut rt = test_runtime((1280., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.tag_browser_open = true;
    rt.state.tag_browser_expanded.insert("#genre".into());
    rt.state.tag_browser_expanded.insert("#comp_cat".into());
    rt.invalidate();
    rt.frame(0.5);

    // Non-category custom columns are excluded; category custom columns are included.
    for excluded in [
        "tb-sec-#notes",
        "tb-sec-#flag",
        "tb-sec-#pages_c",
        "tb-sec-#weight",
        "tb-sec-#readdate",
        "tb-sec-#comp_plain",
    ] {
        assert!(rt.find(excluded).is_none(), "{excluded} must be hidden");
    }
    assert!(rt.find("tb-sec-#genre").is_some());
    assert!(rt.find("tb-sec-#comp_cat").is_some());

    // Tags (10 > collapse_at=5) are partitioned into collapsible letter buckets; publisher is not.
    assert!(
        rt.find("tb-part-tags-0").is_some(),
        "tags above collapse_at must render partition bucket"
    );
    assert!(
        rt.find("tb-item-tags-0").is_none(),
        "partition bucket items start collapsed"
    );
    assert!(
        rt.find("tb-part-publisher-0").is_none() && rt.find("tb-item-publisher-0").is_some(),
        "tag_browser_dont_collapse must keep publisher flat"
    );

    // Clicking a partition bucket expands its items inline.
    click(&mut rt, "tb-part-tags-0");
    assert!(
        rt.find("tb-item-tags-0").is_some(),
        "expanding partition bucket must reveal its tag rows"
    );

    // Filtering bypasses partitions and reveals matching tag directly.
    rt.state.tag_browser_expanded_partitions.clear();
    rt.state.tag_browser_filter = TextEdit::new("Ivory");
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("tb-part-tags-0").is_none());
    assert!(rt.find("tb-item-tags-0").is_some());
    rt.state.tag_browser_filter = TextEdit::new("");

    // Per-library `tag_browser_dont_collapse` in metadata.db overrides gui.json.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('tag_browser_dont_collapse', '[\"tags\"]')",
            [],
        )
        .unwrap();
    }
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("tb-part-tags-0").is_none() && rt.find("tb-item-tags-0").is_some(),
        "per-library metadata.db tag_browser_dont_collapse must keep tags flat"
    );
    assert!(
        rt.find("tb-part-publisher-0").is_some() && rt.find("tb-item-publisher-0").is_none(),
        "per-library metadata.db tag_browser_dont_collapse must override gui.json publisher entry"
    );

    // Explicit `[]` in metadata.db overrides non-empty gui.json tag_browser_dont_collapse list.
    {
        let db = rusqlite::Connection::open(lib.join("metadata.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('tag_browser_dont_collapse', '[]')",
            [],
        )
        .unwrap();
    }
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("tb-part-tags-0").is_some() && rt.find("tb-item-tags-0").is_none(),
        "explicit [] in metadata.db must partition tags"
    );
    assert!(
        rt.find("tb-part-publisher-0").is_some() && rt.find("tb-item-publisher-0").is_none(),
        "explicit [] in metadata.db must override non-empty gui.json list and partition publisher"
    );

    // Switch gui.json to "disable" and reload -> tags render flat without partitions.
    fs::write(
        cfg.join("gui.json"),
        r#"{"tags_browser_partition_method": "disable", "tags_browser_collapse_at": 5}"#,
    )
    .unwrap();
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("tb-part-tags-0").is_none());
    assert!(rt.find("tb-item-tags-0").is_some());
}

#[test]
fn bulk_edit_date_comments_swap_case_transform_rules_and_three_mode_merge() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();

    let f1 = dir.path().join("b1.txt");
    let f2 = dir.path().join("b2.html");
    fs::write(&f1, b"first book text").unwrap();
    fs::write(&f2, b"<p>second book html</p>").unwrap();

    let id1 = bindery_catalogue::add(
        &lib,
        &f1,
        &bindery_catalogue::Import {
            title: "Hello World".into(),
            authors: vec!["ada lovelace".into()],
            fields: BTreeMap::from([
                ("tags".into(), "sci-fi, old-tag".into()),
                ("publisher".into(), "old press".into()),
                ("series".into(), "beta arc".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();
    let id2 = bindery_catalogue::add(
        &lib,
        &f2,
        &bindery_catalogue::Import {
            title: "Second Book".into(),
            authors: vec!["Other Author".into()],
            fields: BTreeMap::from([
                ("tags".into(), "ExtraTag".into()),
                ("publisher".into(), "Source Press".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.selected_books.insert(id1);
    rt.state.open_bulk_editor();

    // (a) Date added (timestamp) set + (b) Comments set + (c) SwapCase.
    rt.state
        .tools
        .bulk
        .timestamp_field
        .set_value(rune_kit::DateValue::parse("2024-03-15"));
    rt.state.tools.bulk.comments = TextEdit::new("<p>Bulk editorial note</p>");
    rt.state.tools.bulk.title_case = Some(bindery_catalogue::bulk::TitleCase::SwapCase);

    // (d) Transform rules tab for tags, authors, publisher, series.
    click(&mut rt, "bulk-tabs/segments/#0/segment3");
    assert!(rt.find("bulk-tab-transform").is_some());
    // Tag rule: Replace "sci-fi" -> "Science Fiction"
    rt.state.tools.bulk.tr_query = TextEdit::new("sci-fi");
    rt.state.tools.bulk.tr_replace = TextEdit::new("Science Fiction");
    click(&mut rt, "bulk-tr-add");
    // Tag rule 2: Remove "old-tag"
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Remove;
    rt.state.tools.bulk.tr_query = TextEdit::new("old-tag");
    click(&mut rt, "bulk-tr-add");
    assert_eq!(rt.state.tools.bulk.tr_tags.len(), 2);
    // Authors rule: Capitalize "ada lovelace"
    click(&mut rt, "bulk-tr-target/segment1");
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Capitalize;
    rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::Has;
    rt.state.tools.bulk.tr_query = TextEdit::new("ada");
    click(&mut rt, "bulk-tr-add");
    // Publisher rule: Upper "old press"
    click(&mut rt, "bulk-tr-target/segment2");
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Upper;
    rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::OneOf;
    rt.state.tools.bulk.tr_query = TextEdit::new("old press");
    click(&mut rt, "bulk-tr-add");
    // Series rule: TitleCase "beta arc"
    click(&mut rt, "bulk-tr-target/segment3");
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::TitleCase;
    rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::OneOf;
    rt.state.tools.bulk.tr_query = TextEdit::new("beta arc");
    click(&mut rt, "bulk-tr-add");

    click(&mut rt, "preview-bulk");
    assert!(rt.state.tools.bulk.confirm.is_some());
    click(&mut rt, "apply-bulk");
    drain_ui_job(&mut rt);

    let meta1 = bindery_catalogue::metadata(&lib, id1).unwrap();
    assert_eq!(meta1["title"], "hELLO wORLD");
    assert_eq!(meta1["comments"], "<p>Bulk editorial note</p>");
    assert!(
        meta1["timestamp"]
            .as_str()
            .is_some_and(|s| s.starts_with("2024-03-15")),
        "timestamp should update to 2024-03-15: {:?}",
        meta1["timestamp"]
    );
    assert_eq!(meta1["tags"], serde_json::json!(["Science Fiction"]));
    assert_eq!(meta1["authors"], serde_json::json!(["Ada Lovelace"]));
    assert_eq!(meta1["publisher"], "OLD PRESS");
    assert_eq!(meta1["series"], "Beta Arc");

    // Verify clear_timestamp + clear_comments.
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Basic;
    rt.state.tools.bulk.clear_timestamp = true;
    rt.state.tools.bulk.clear_comments = true;
    rt.state.tools.bulk.comments = TextEdit::new("");
    rt.state.tools.bulk.title_case = None;
    rt.state.tools.bulk.tr_tags.clear();
    rt.state.tools.bulk.tr_authors.clear();
    rt.state.tools.bulk.tr_publisher.clear();
    rt.state.tools.bulk.tr_series.clear();
    rt.state.preview_bulk_edit();
    rt.state.apply_bulk_edit();
    drain_ui_job(&mut rt);
    let meta1_cleared = bindery_catalogue::metadata(&lib, id1).unwrap();
    assert_eq!(meta1_cleared["comments"], "");
    assert!(
        meta1_cleared["timestamp"]
            .as_str()
            .is_some_and(|s| s.starts_with("0101-")),
        "cleared timestamp should reset to Calibre undefined date: {:?}",
        meta1_cleared["timestamp"]
    );

    // (e) 3-mode Merge: "Merge only formats — delete others" attaches HTML format and deletes id2
    //     WITHOUT modifying id1's tags/publisher metadata.
    rt.state.close_tools();
    rt.state.select(Some(id1));
    rt.state.selected_books.insert(id1);
    rt.state.selected_books.insert(id2);
    rt.state.toggle_bulk_panel(BulkPanel::Merge);
    rt.invalidate();
    rt.frame(0.5);
    assert!(rt.find("bulk-merge-keep").is_some());
    assert!(rt.find("bulk-merge-only-formats").is_some());
    assert!(rt.find("bulk-merge-delete").is_some());
    click(&mut rt, "bulk-merge-only-formats");
    drain_ui_job(&mut rt);

    let reloaded = Library::open(&lib).unwrap();
    assert_eq!(reloaded.books.len(), 1);
    let merged = &reloaded.books[0];
    assert_eq!(merged.id, id1);
    assert!(merged.formats.iter().any(|f| f.name == "TXT"));
    assert!(merged.formats.iter().any(|f| f.name == "HTML"));
    assert_eq!(
        merged.tags,
        vec!["Science Fiction".to_owned()],
        "OnlyFormatsDeleteOthers must not alter target metadata"
    );
}

#[test]
fn background_page_scan_and_recount_pages_action() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("story.txt");
    fs::write(&src, "word ".repeat(600)).unwrap();
    let (id1, _) = bindery_catalogue::import_file(&lib, &src).unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.page_scan_enabled = true;
    rt.state.set_library(Library::open(&lib).unwrap());
    assert!(
        !rt.state.busy,
        "background page scan must never block interactive UI with busy=true"
    );

    // Poll background page_scan_loader until it updates pages in-place.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while crate::catalogue::book_pages(rt.state.book().unwrap()).is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "background scan_pages timed out"
        );
        rt.state.poll_background_loads();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let initial_pages = crate::catalogue::book_pages(rt.state.book().unwrap()).unwrap();
    assert!(initial_pages >= 1);

    // Modify stored book text so recount changes page count, then trigger Recount Pages via menu.
    let book = rt.state.book().unwrap().clone();
    let file_path = book.file(&lib, &book.formats[0]).unwrap();
    fs::write(&file_path, "paragraph ".repeat(2500)).unwrap();
    rt.state.selected_books.insert(id1);
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-recount-pages", tx)));
    drain_ui_job(&mut rt);
    let recounted_pages = crate::catalogue::book_pages(rt.state.book().unwrap()).unwrap();
    assert!(
        recounted_pages > initial_pages,
        "Recount pages must recompute page count ({recounted_pages} > {initial_pages})"
    );
    assert!(rt.state.message.contains("Recounted pages for 1 book"));
}

#[test]
fn tag_browser_category_link_and_note_dialogs_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("solaris.txt");
    fs::write(&src, b"ocean planet").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Solaris".into(),
            authors: vec!["Stanislaw Lem".into()],
            fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());

    // 1. Manage link dialog: open, load, save URL, reopen to verify, then clear.
    rt.state.open_category_link_dialog("tags", "Tags", "SciFi");
    drain_ui_job(&mut rt);
    assert!(rt.find("category-meta-dialog").is_some());
    assert!(rt.find("cat-meta-clear").is_none());
    rt.state.category_meta_dialog.as_mut().unwrap().input =
        TextEdit::new("https://example.org/scifi");
    click(&mut rt, "cat-meta-save");
    drain_ui_job(&mut rt);
    assert!(rt.state.category_meta_dialog.is_none());
    assert_eq!(
        bindery_catalogue::links::get(&lib, "tags", "SciFi")
            .unwrap()
            .as_deref(),
        Some("https://example.org/scifi")
    );

    rt.state.open_category_link_dialog("tags", "Tags", "SciFi");
    drain_ui_job(&mut rt);
    assert_eq!(
        rt.state.category_meta_dialog.as_ref().unwrap().input.text,
        "https://example.org/scifi"
    );
    assert!(rt.find("cat-link-open").is_some());
    assert!(rt.find("cat-meta-clear").is_some());
    click(&mut rt, "cat-meta-clear");
    drain_ui_job(&mut rt);
    assert_eq!(
        bindery_catalogue::links::get(&lib, "tags", "SciFi").unwrap(),
        None
    );

    // 2. View/edit note dialog: open, save note, verify notes DB + has_note: search, then delete.
    rt.state.open_category_note_dialog("tags", "Tags", "SciFi");
    drain_ui_job(&mut rt);
    assert!(rt.find("category-meta-dialog").is_some());
    rt.state.category_meta_dialog.as_mut().unwrap().input =
        TextEdit::new("Classic philosophical science fiction");
    click(&mut rt, "cat-meta-save");
    drain_ui_job(&mut rt);
    assert!(rt.state.category_meta_dialog.is_none());
    let saved_note = bindery_catalogue::notes::get(&lib, "tags", "SciFi")
        .unwrap()
        .expect("saved category note");
    assert_eq!(saved_note.html, "Classic philosophical science fiction");
    rt.state.query = TextEdit::new("has_note:tags");
    rt.state.filter();
    assert_eq!(rt.state.matches.len(), 1);

    rt.state.open_category_note_dialog("tags", "Tags", "SciFi");
    drain_ui_job(&mut rt);
    assert_eq!(
        rt.state.category_meta_dialog.as_ref().unwrap().input.text,
        "Classic philosophical science fiction"
    );
    assert!(rt.find("cat-meta-clear").is_some());
    click(&mut rt, "cat-meta-clear");
    drain_ui_job(&mut rt);
    assert_eq!(
        bindery_catalogue::notes::get(&lib, "tags", "SciFi").unwrap(),
        None
    );
    rt.state.query = TextEdit::new("has_note:tags");
    rt.state.filter();
    assert!(rt.state.matches.is_empty());
}

#[test]
fn p2_rating_categories_disable_notes_in_tag_browser() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "crating",
        "My Rating",
        "rating",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "genre", "Genre", "text", false, serde_json::json!({}))
        .unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"chapter one").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Rated Book".into(),
            authors: vec!["Author One".into()],
            fields: BTreeMap::from([
                ("rating".into(), "4".into()),
                ("tags".into(), "SciFi".into()),
                ("#crating".into(), "4".into()),
                ("#genre".into(), "Fiction".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();

    let opened = Library::open(&lib).unwrap();
    let crating_col = opened
        .custom_columns
        .iter()
        .find(|c| c.key == "#crating")
        .unwrap();
    let genre_col = opened
        .custom_columns
        .iter()
        .find(|c| c.key == "#genre")
        .unwrap();
    assert!(!ui::category_supports_notes("rating", None));
    assert!(!ui::category_supports_notes("#crating", Some(crating_col)));
    assert!(ui::category_supports_notes("tags", None));
    assert!(ui::category_supports_notes("languages", None));
    assert!(ui::category_supports_notes("#genre", Some(genre_col)));

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(opened);
    rt.state.tag_browser_open = true;
    rt.state.tag_browser_expanded.insert("rating".into());
    rt.state.tag_browser_expanded.insert("#crating".into());
    rt.state.tag_browser_expanded.insert("#genre".into());
    rt.state.tag_browser_expanded.insert("tags".into());
    rt.invalidate();
    rt.frame(0.5);

    for (key, expect_note) in [
        ("tb-item-rating-0", false),
        ("tb-item-#crating-0", false),
        ("tb-item-tags-0", true),
        ("tb-item-#genre-0", true),
    ] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing `{key}`"));
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.5);
        let menu = rt
            .popup_menu()
            .unwrap_or_else(|| panic!("missing context menu for `{key}`"));
        assert_eq!(
            menu.find("edit-note").is_some(),
            expect_note,
            "`{key}` edit-note presence mismatch"
        );
        rt.resolve_popup(None).unwrap();
        rt.frame(0.5);
    }
}

#[test]
fn p2_authors_and_is_names_first_letter_partition_uses_sort_key() {
    let Some(cfg) = run_isolated_config(
        "tests::p2_authors_and_is_names_first_letter_partition_uses_sort_key",
        false,
    ) else {
        return;
    };

    fs::write(
        cfg.join("gui.json"),
        r#"{
            "tags_browser_partition_method": "first letter",
            "tags_browser_collapse_at": 4,
            "tags_browser_collapse_fl_at": 2
        }"#,
    )
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "editor",
        "Editor",
        "text",
        true,
        serde_json::json!({"is_names": true}),
    )
    .unwrap();

    // First-name initials descend (Z..Q) while last-name sort keys ascend (A..J).
    let people = [
        "Zoe Adams",
        "Yara Baker",
        "Xander Clark",
        "Wendy Davis",
        "Victor Evans",
        "Uma Frost",
        "Toby Grant",
        "Sara Hill",
        "Ryan Ivory",
        "Quinn Jones",
    ];
    for (idx, person) in people.iter().enumerate() {
        let src = dir.path().join(format!("p{idx}.txt"));
        fs::write(&src, format!("Book by {person}")).unwrap();
        bindery_catalogue::add(
            &lib,
            &src,
            &bindery_catalogue::Import {
                title: format!("Book {idx}"),
                authors: vec![(*person).to_owned()],
                fields: BTreeMap::from([("#editor".into(), (*person).to_owned())]),
                cover: None,
            },
        )
        .unwrap();
    }

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.tag_browser_open = true;
    rt.state.tag_browser_expanded.insert("authors".into());
    rt.state.tag_browser_expanded.insert("#editor".into());
    rt.invalidate();
    rt.frame(0.5);

    let bucket_labels = |rt: &rune::Runtime<State>, field: &str| -> Vec<String> {
        let prefix = format!("tb-part-{field}-");
        let mut rows: Vec<(f32, String)> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with(&prefix)))
            .map(|e| (e.rect[1], e.label.unwrap_or_default()))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, l)| l).collect()
    };

    let assert_monotonic = |labels: &[String], context: &str| {
        assert!(
            labels.len() >= 2,
            "{context}: expected multiple partition buckets, got {labels:?}"
        );
        let mut prev_end: Option<char> = None;
        for lbl in labels {
            let parts: Vec<&str> = lbl.split(" – ").collect();
            let first = parts[0].chars().next().unwrap();
            let last = parts.last().unwrap().chars().next().unwrap();
            assert!(
                first <= last,
                "{context}: reversed bucket `{lbl}` in {labels:?}"
            );
            if let Some(pe) = prev_end {
                assert!(
                    pe < first,
                    "{context}: overlapping/non-monotonic buckets after `{pe}` -> `{lbl}` in {labels:?}"
                );
            }
            prev_end = Some(last);
        }
    };

    let author_buckets_sort = bucket_labels(&rt, "authors");
    let editor_buckets_sort = bucket_labels(&rt, "#editor");
    assert_monotonic(&author_buckets_sort, "authors by author_sort");
    assert_monotonic(&editor_buckets_sort, "#editor by author_sort");
    assert!(
        author_buckets_sort[0].starts_with('A'),
        "author_sort buckets must start at A (Adams), got {author_buckets_sort:?}"
    );
    assert!(
        editor_buckets_sort[0].starts_with('A'),
        "is_names buckets must start at A (Adams), got {editor_buckets_sort:?}"
    );

    // Switching categories_sort_authors_by_name = true partitions monotonically on display name (Q..Z).
    fs::write(
        cfg.join("tweaks.json"),
        serde_json::json!({"categories_sort_authors_by_name": true}).to_string(),
    )
    .unwrap();
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    let author_buckets_name = bucket_labels(&rt, "authors");
    let editor_buckets_name = bucket_labels(&rt, "#editor");
    assert_monotonic(&author_buckets_name, "authors by display name");
    assert_monotonic(&editor_buckets_name, "#editor by display name");
    assert!(
        author_buckets_name[0].starts_with('Q'),
        "display-name buckets must start at Q (Quinn), got {author_buckets_name:?}"
    );
    assert!(
        editor_buckets_name[0].starts_with('Q'),
        "display-name is_names buckets must start at Q (Quinn), got {editor_buckets_name:?}"
    );
}

#[test]
fn p2_category_meta_dialog_error_lifecycle_and_same_library_reload() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"hello").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Book".into(),
            authors: vec!["Author".into()],
            fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());

    // 1. Guard save_category_meta_dialog on dlg.loaded, and close modal on load error (!dlg.loaded).
    rt.state.category_meta_dialog = Some(crate::CategoryMetaDialog {
        kind: crate::CategoryMetaKind::Link,
        field: "tags".into(),
        field_label: "Tags".into(),
        value: "SciFi".into(),
        input: TextEdit::new("https://example.com"),
        original: String::new(),
        loaded: false,
        error: None,
    });
    rt.state.save_category_meta_dialog(false);
    assert!(
        !rt.state.busy,
        "save_category_meta_dialog must be a no-op while !dlg.loaded"
    );
    rt.state
        .apply_update(Err("Could not read metadata.db".into()), None);
    assert!(
        rt.state.category_meta_dialog.is_none(),
        "load error while !dlg.loaded must close category_meta_dialog"
    );
    assert_eq!(rt.state.message, "Could not read metadata.db");

    // 2. Save error renders inline Callout::danger inside mount_category_meta_dialog.
    rt.state
        .open_category_link_dialog("tags", "Tags", "MissingTag");
    drain_ui_job(&mut rt);
    assert!(rt.state.category_meta_dialog.as_ref().unwrap().loaded);
    rt.state.category_meta_dialog.as_mut().unwrap().input =
        TextEdit::new("https://example.com/missing");
    click(&mut rt, "cat-meta-save");
    drain_ui_job(&mut rt);
    let dlg = rt
        .state
        .category_meta_dialog
        .as_ref()
        .expect("dialog stays open on save error so user can recover");
    assert!(
        dlg.error
            .as_deref()
            .is_some_and(|e| e.contains("was not found")),
        "save error must be stored on dialog: {:?}",
        dlg.error
    );
    assert!(
        find_element(&rt, "cat-meta-error").is_some(),
        "inline Callout::danger must render inside category_meta_dialog on save error"
    );

    // 3. Native menu actions (menu-refresh, menu-library-tools) are guarded while
    //    category_meta_dialog is open so unsaved edits cannot be clobbered, and unrelated
    //    job errors do not overwrite dlg.error.
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-refresh", tx)));
    assert!(
        !rt.state.busy,
        "menu-refresh must be blocked while category_meta_dialog is open"
    );
    assert!(
        rt.state.category_meta_dialog.is_some(),
        "menu-refresh must not close an open category_meta_dialog"
    );
    rt.state
        .apply_update(Err("Unrelated background error".into()), None);
    assert!(
        rt.state
            .category_meta_dialog
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("was not found")),
        "unrelated job errors must not clobber category_meta_dialog.error"
    );
    // Clean same-library reload still clears a clean category_meta_dialog.
    rt.state.category_meta_dialog.as_mut().unwrap().input = TextEdit::new("");
    rt.state.set_library(Library::open(&lib).unwrap());
    assert!(
        rt.state.category_meta_dialog.is_none(),
        "same-library reload must clear an unmodified category_meta_dialog"
    );
}

#[test]
fn p2_page_scan_defers_while_editor_or_busy_and_refilters_pages_queries_and_vls() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("novel.txt");
    fs::write(&src, "word ".repeat(700)).unwrap();
    let (id1, _) = bindery_catalogue::import_file(&lib, &src).unwrap();
    let id2 = bindery_catalogue::add_checked(
        &lib,
        None,
        &bindery_catalogue::Import {
            title: "Empty Entry".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();
    bindery_catalogue::saved::update_virtual_library(&lib, "Unscanned", Some("pages:false"))
        .unwrap();

    // Part A: Active search `pages:false` under default Sort::Title + open dirty editor.
    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.order = Sort::Title;
    rt.state.query = TextEdit::new("pages:false");
    rt.state.filter();
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "field-0");
    rt.key(rune::Key::Text(" Draft".into()).into());
    rt.frame(0.5);
    assert!(rt.state.editor.as_ref().unwrap().is_dirty());

    rt.state.page_scan_enabled = true;
    rt.state.schedule_page_scan();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rt.state.pending_page_scan.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "background page scan timed out"
        );
        rt.state.poll_background_loads();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Editor must stay open with unsaved changes intact while pending_page_scan is deferred.
    assert!(
        rt.state
            .editor
            .as_ref()
            .is_some_and(|ed| ed.book_id == id1 && ed.is_dirty()),
        "background page scan must never discard unsaved Metadata Editor edits"
    );
    assert!(
        rt.state
            .matches
            .iter()
            .any(|&i| rt.state.library.as_ref().unwrap().books[i].id == id1),
        "matches must stay unchanged while page scan is deferred"
    );

    // Also stays deferred while `busy == true` even after editor closes.
    rt.state.editor = None;
    rt.state.busy = true;
    assert!(!rt.state.poll_background_loads());
    assert!(rt.state.pending_page_scan.is_some());

    // Once `!busy && editor.is_none()`, scan flushes and re-filters `pages:false` even under Sort::Title!
    rt.state.busy = false;
    assert!(rt.state.poll_background_loads());
    assert!(rt.state.pending_page_scan.is_none());
    let matched_ids: Vec<i64> = rt
        .state
        .matches
        .iter()
        .map(|&i| rt.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(
        matched_ids,
        vec![id2],
        "flushed page scan must re-filter `pages:false` under Sort::Title"
    );

    // Part B: Active Virtual Library referencing `pages:false` under default Sort::Title.
    let mut rt2 = test_runtime((1180., 800.));
    let mut opened = Library::open(&lib).unwrap();
    // Simulate pre-scan state for id1 in memory, then inject a pending scan result.
    for b in &mut opened.books {
        b.extra.remove("pages");
    }
    rt2.state.set_library(opened);
    rt2.state.order = Sort::Title;
    rt2.state.active_virtual_library = Some("Unscanned".into());
    rt2.state.filter();
    assert_eq!(rt2.state.matches.len(), 2);
    rt2.state.pending_page_scan = Some(crate::PageScanLoaded {
        root: rt2.state.root().unwrap(),
        pages: BTreeMap::from([(id1, vec!["5".into()])]),
    });
    assert!(rt2.state.poll_background_loads());
    let vl_ids: Vec<i64> = rt2
        .state
        .matches
        .iter()
        .map(|&i| rt2.state.library.as_ref().unwrap().books[i].id)
        .collect();
    assert_eq!(
        vl_ids,
        vec![id2],
        "flushed page scan must re-filter active virtual library referencing `pages`"
    );
}

#[test]
fn p2_recount_pages_reports_info_for_unreadable_and_menu_never_falls_through() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();

    let readable = dir.path().join("good.txt");
    fs::write(&readable, "word ".repeat(600)).unwrap();
    let (good_id, _) = bindery_catalogue::import_file(&lib, &readable).unwrap();

    let corrupt = dir.path().join("broken.pdf");
    fs::write(&corrupt, b"not a valid pdf file").unwrap();
    let corrupt_id = bindery_catalogue::add(
        &lib,
        &corrupt,
        &bindery_catalogue::Import {
            title: "Broken PDF".into(),
            authors: vec!["Author".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let empty_id = bindery_catalogue::add_checked(
        &lib,
        None,
        &bindery_catalogue::Import {
            title: "Empty Book".into(),
            ..Default::default()
        },
        true,
    )
    .unwrap()
    .unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());

    // 1. Recount on empty book -> Info ("No readable pages found..."), not Success.
    rt.state.recount_pages_for(vec![empty_id]);
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    assert!(
        rt.state.message.contains("No readable pages"),
        "unexpected message: {}",
        rt.state.message
    );

    // 2. Recount on corrupt/unreadable PDF -> Info, not false Success.
    rt.state.recount_pages_for(vec![corrupt_id]);
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Info);
    assert!(
        rt.state.message.contains("No readable pages"),
        "unexpected message: {}",
        rt.state.message
    );

    // 3. Mixed recount [corrupt_id, good_id] -> Success reporting only 1 book (not 2).
    rt.state.recount_pages_for(vec![corrupt_id, good_id]);
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(rt.state.message, "Recounted pages for 1 book.");

    // 4. Native menu Recount Pages: checked empty book must NOT fall through to unchecked focused formatted book.
    rt.state.select(Some(good_id));
    rt.state.selected_books.clear();
    rt.state.selected_books.insert(empty_id);
    rt.state.clear_message();
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-recount-pages", tx)));
    assert!(
        !rt.state.busy,
        "menu-recount-pages must not fall through to unchecked focused book when checked books lack formats"
    );

    // When no books are checked, focused formatted book IS recounted.
    rt.state.selected_books.clear();
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-recount-pages", tx)));
    assert!(rt.state.busy);
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    assert_eq!(rt.state.message, "Recounted pages for 1 book.");
}

#[test]
fn p2_bulk_transform_validation_and_single_value_comma_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"text").unwrap();
    let id = bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Book".into(),
            authors: vec!["Ada Lovelace".into()],
            fields: BTreeMap::from([
                ("publisher".into(), "Old, Press".into()),
                ("series".into(), "First, Arc".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.selected_books.insert(id);
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Transform;

    // Invalid regex rejected on Publisher (TransformTarget::Single) and Tags (TransformTarget::Tags).
    for target in [
        crate::bulk_edit::TransformTarget::Tags,
        crate::bulk_edit::TransformTarget::Authors,
        crate::bulk_edit::TransformTarget::Publisher,
        crate::bulk_edit::TransformTarget::Series,
    ] {
        rt.state.tools.bulk.tr_target = target;
        rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Remove;
        rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::Matches;
        rt.state.tools.bulk.tr_query = TextEdit::new("[unclosed");
        rt.state.add_tr_rule();
        assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
    }

    // Single-value Publisher/Series rules preserve commas in OneOf query and Replace value.
    rt.state.tools.bulk.tr_target = crate::bulk_edit::TransformTarget::Publisher;
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Replace;
    rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::OneOf;
    rt.state.tools.bulk.tr_query = TextEdit::new("Old, Press");
    rt.state.tools.bulk.tr_replace = TextEdit::new("Acme, Inc.");
    rt.state.add_tr_rule();
    assert!(rt.state.message.is_empty());

    rt.state.tools.bulk.tr_target = crate::bulk_edit::TransformTarget::Series;
    rt.state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Replace;
    rt.state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::OneOf;
    rt.state.tools.bulk.tr_query = TextEdit::new("First, Arc");
    rt.state.tools.bulk.tr_replace = TextEdit::new("Second, Arc");
    rt.state.add_tr_rule();
    assert!(rt.state.message.is_empty());

    rt.state.preview_bulk_edit();
    assert!(rt.state.tools.bulk.confirm.is_some());
    rt.state.apply_bulk_edit();
    drain_ui_job(&mut rt);

    let meta = bindery_catalogue::metadata(&lib, id).unwrap();
    assert_eq!(meta["publisher"], "Acme, Inc.");
    assert_eq!(meta["series"], "Second, Arc");
}

#[test]
fn audit_worker_panic_clears_busy_and_sets_error() {
    let mut s = State::default();
    s.run(
        "Panicking job…",
        || -> crate::actions::Result<crate::Update> {
            panic!("simulated background panic");
        },
    );
    assert!(s.busy);
    drain_job(&mut s);
    assert!(!s.busy, "worker panic must not wedge State.busy = true");
    assert_eq!(s.message_level, crate::theme::StatusLevel::Error);
    assert_eq!(s.message, "Background task failed unexpectedly.");
}

#[test]
fn audit_stale_closed_popup_menu_does_not_block_keys_and_shortcuts_guards_busy() {
    let (_dir, lib_path) = make_library(2);
    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.invalidate();
    rt.frame(0.5);

    // 1. Trigger a popup menu via tx.popup_menu and verify blur/dismissal clears is_open().
    let mut rt_popup = rune::App::new(rune::AppSpec::new(
        "test",
        (1180.0, 800.0),
        State::default,
        ui::view,
    ))
    .in_window_popup_menus(true)
    .on_popup_menu(|s: &mut State, req: rune::PopupMenuRequest, _| {
        s.popup_menu = Some(req);
    })
    .headless_runtime((1180.0, 800.0), rune::Env::new(false, 1.0));
    rt_popup
        .state
        .set_library(Library::open(&lib_path).unwrap());
    rt_popup.frame(0.5);
    rt_popup.update(|_, tx| {
        let menu = rune::PopupMenu::new().item(rune::PopupItem::new("a", "Alpha"));
        tx.popup_menu(menu, (40.0, 40.0), |_: &mut State, _, _| {});
    });
    rt_popup.frame(0.5);
    assert!(rt_popup.state.has_open_popup_menu());
    let rx_req = rt_popup.state.popup_menu.clone();
    // Simulate Rune dismissing the menu (e.g. window blur) while State.popup_menu still holds Some(req).
    rt_popup.update(|_, tx| tx.resolve_popup_menu(None));
    rt_popup.frame(0.5);
    rt_popup.state.popup_menu = rx_req;
    assert!(rt_popup.state.popup_menu.is_some());
    assert!(
        !rt_popup.state.has_open_popup_menu(),
        "closed PopupMenuRequest must not report has_open_popup_menu() == true"
    );
    // Keyboard shortcuts remain responsive despite stale Some(closed_req).
    let first = rt_popup.state.selected;
    rt_popup.key(rune::Key::Down.into());
    rt_popup.frame(0.5);
    assert_ne!(rt_popup.state.selected, first);

    // 2. menu-shortcuts is guarded by !s.busy.
    rt.state.busy = true;
    rt.state.shortcuts_open = false;
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-shortcuts", tx)));
    assert!(!rt.state.shortcuts_open);
    rt.state.busy = false;
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-shortcuts", tx)));
    assert!(rt.state.shortcuts_open);

    // 3. Shortcuts dialog mounts AFTER category_meta_dialog so it appears on top.
    rt.state.category_meta_dialog = Some(crate::CategoryMetaDialog {
        kind: crate::CategoryMetaKind::Link,
        field: "tags".into(),
        field_label: "Tags".into(),
        value: "SciFi".into(),
        input: TextEdit::new(""),
        original: String::new(),
        loaded: true,
        error: None,
    });
    rt.invalidate();
    rt.frame(0.5);
    let els = rt.elements();
    let cat_pos = els
        .iter()
        .position(|e| e.key.as_deref() == Some("category-meta-dialog"))
        .expect("category-meta-dialog mounted");
    let shortcuts_pos = els
        .iter()
        .position(|e| e.key.as_deref() == Some("shortcuts-overlay"))
        .expect("shortcuts-overlay mounted");
    assert!(
        shortcuts_pos > cat_pos,
        "shortcuts dialog must mount after other modals so it stacks on top"
    );
}

#[test]
fn audit_bulk_auto_number_series_tweak_tr_target_and_sr_preset_validation() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"hello").unwrap();
    let id = bindery_catalogue::import_file(&lib, &src).unwrap().0;

    let mut rt = test_runtime((1180., 800.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.selected_books.insert(id);
    rt.state.open_bulk_editor();

    // 1. Auto-number series leaves spec.series_step == None when both start & step are blank.
    rt.state.tools.bulk.series = TextEdit::new("Cycle");
    rt.state.tools.bulk.auto_number_series = true;
    let (spec, _) = rt.state.tools.bulk.build_spec_with_columns(&[]);
    assert_eq!(spec.series.as_deref(), Some("Cycle"));
    assert!(spec.auto_number_series);
    assert_eq!(spec.series_start, None);
    assert_eq!(
        spec.series_step, None,
        "auto mode must leave series_step = None so Calibre series_index_auto_increment tweaks apply"
    );

    // 2. Switching Transform target clears tr_query and tr_replace.
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Transform;
    rt.state.tools.bulk.tr_query = TextEdit::new("old-tag");
    rt.state.tools.bulk.tr_replace = TextEdit::new("new-tag");
    rt.invalidate();
    rt.frame(0.5);
    click(&mut rt, "bulk-tr-target/segment1");
    assert_eq!(
        rt.state.tools.bulk.tr_target,
        crate::bulk_edit::TransformTarget::Authors
    );
    assert!(rt.state.tools.bulk.tr_query.text.is_empty());
    assert!(rt.state.tools.bulk.tr_replace.text.is_empty());

    // 3. Loading an S&R preset with a missing #custom_col resets it with a clear status note,
    //    and append_selected_sr_preset rejects missing #custom_col.
    rt.state.tools.bulk.sr_saved_queries = vec![bindery_catalogue::bulk::SavedSearchReplace {
        name: "CustomPreset".into(),
        step: bindery_catalogue::bulk::SearchReplaceStep {
            field: "#missing_src".into(),
            destination: Some("#missing_dst".into()),
            mode: bindery_catalogue::bulk::ReplaceMode::Replace,
            search: "foo".into(),
            replace: "bar".into(),
            regex: false,
            case_sensitive: false,
            template: None,
            replace_func: None,
            src_ident: None,
            dst_ident: None,
            split_result: false,
        },
    }];
    rt.state.load_sr_preset("CustomPreset");
    assert_eq!(rt.state.tools.bulk.sr_field, "title");
    assert_eq!(rt.state.tools.bulk.sr_dest, None);
    assert!(
        rt.state.message.contains("#missing_src") && rt.state.message.contains("#missing_dst"),
        "expected status note about missing custom columns, got: {}",
        rt.state.message
    );
    rt.state.append_selected_sr_preset();
    assert!(rt.state.tools.bulk.sr_steps.is_empty());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
}

#[test]
fn audit_handle_library_key_respects_shift_sidebar_and_table_focus() {
    let (_dir, lib_path) = make_library(4);
    let mut rt = test_runtime((1280., 820.));
    rt.state.set_library(Library::open(&lib_path).unwrap());
    rt.state.tag_browser_open = true;
    rt.invalidate();
    rt.frame(0.5);
    let first_id = rt.state.selected.unwrap();

    // 1. Shift+Down must NOT be stolen by handle_library_key.
    rt.key(rune::KeyEvent {
        key: rune::Key::Down,
        mods: rune::Mods {
            shift: true,
            ..Default::default()
        },
    });
    rt.frame(0.5);
    assert_eq!(
        rt.state.selected,
        Some(first_id),
        "Shift+Down must not be intercepted by handle_library_key"
    );

    // 2. When focus is inside Tag Browser, Up/Down must not change book selection.
    click(&mut rt, "tb-sort/segment1");
    assert!(focus_within(&mut rt, "tag-browser"));
    rt.key(rune::Key::Down.into());
    rt.frame(0.5);
    assert_eq!(
        rt.state.selected,
        Some(first_id),
        "Down arrow inside tag-browser must not hijack book selection"
    );

    // 3. When focus is outside tag-browser/book-table, Down arrow still steps book selection.
    rt.update(|_, tx| tx.blur());
    rt.frame(0.5);
    rt.key(rune::Key::Down.into());
    rt.frame(0.5);
    assert_ne!(rt.state.selected, Some(first_id));
}

#[test]
fn audit_metadata_identifiers_half_star_rating_empty_custom_series_and_no_change_tweak() {
    let Some(cfg_dir) = run_isolated_config(
        "tests::audit_metadata_identifiers_half_star_rating_empty_custom_series_and_no_change_tweak",
        false,
    ) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "hrating",
        "Half Rating",
        "rating",
        false,
        serde_json::json!({"allow_half_stars": true}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "subseries",
        "Subseries",
        "series",
        false,
        serde_json::json!({}),
    )
    .unwrap();

    let src1 = dir.path().join("a.txt");
    let src2 = dir.path().join("b.txt");
    fs::write(&src1, b"a").unwrap();
    fs::write(&src2, b"b").unwrap();
    let id1 = bindery_catalogue::add(
        &lib,
        &src1,
        &bindery_catalogue::Import {
            title: "Book A".into(),
            authors: vec!["Author".into()],
            fields: BTreeMap::from([
                ("series".into(), "ExistingSeries".into()),
                ("series_index".into(), "4".into()),
                ("#hrating".into(), "7".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();
    let id2 = bindery_catalogue::add(
        &lib,
        &src2,
        &bindery_catalogue::Import {
            title: "Book B".into(),
            authors: vec!["Author".into()],
            fields: BTreeMap::from([("series_index".into(), "3.5".into())]),
            cover: None,
        },
    )
    .unwrap();

    // 1. Half-star custom rating column preserves 7 (3.5★) via half-star Select without rounding to 4★,
    //    and empty custom series_index stays clean when parent custom series is empty.
    let mut rt = test_runtime((1200., 900.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id1));
    rt.state.edit();
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.editor.as_ref().unwrap().value("#hrating"), "7");
    assert!(
        rt.find("custom-#hrating-trigger").is_some(),
        "half-star custom rating column must render half-star Select"
    );
    assert!(
        !rt.state.editor.as_ref().unwrap().is_dirty(),
        "empty custom series_index with empty parent custom series must not mark editor dirty"
    );

    // 2. apply_lookup preserves valid existing identifiers even when one draft token is malformed.
    rt.state
        .editor
        .as_mut()
        .unwrap()
        .set_field_text("identifiers", "isbn:9780143127741, badtoken".into());
    rt.state.test_apply_lookup_values(
        id1,
        BTreeMap::from([("identifiers".into(), "doi:10.1234/abc".into())]),
    );
    let merged_ids = rt.state.editor.as_ref().unwrap().value("identifiers");
    assert!(
        merged_ids.contains("isbn:9780143127741") && merged_ids.contains("doi:10.1234/abc"),
        "valid existing identifiers must be preserved alongside incoming identifiers, got: {merged_ids}"
    );

    // 3. series_index_auto_increment = "no_change" leaves series_index untouched on pick_metadata_choice.
    fs::write(
        cfg_dir.join("tweaks.py"),
        "series_index_auto_increment = 'no_change'\n",
    )
    .unwrap();
    rt.state.select(Some(id2));
    rt.state.edit();
    rt.state
        .pick_metadata_choice("series", "ExistingSeries", false);
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("series"),
        "ExistingSeries"
    );
    assert_eq!(
        rt.state.editor.as_ref().unwrap().value("series_index"),
        "3.5",
        "no_change tweak must leave existing series_index untouched"
    );
}

#[test]
fn audit_cover_lightbox_full_res_merge_order_bulk_reconvert_calibre_urls_and_parity() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let src1 = dir.path().join("one.txt");
    let src2 = dir.path().join("two.txt");
    let src3 = dir.path().join("three.txt");
    fs::write(&src1, b"book one").unwrap();
    fs::write(&src2, b"book two").unwrap();
    fs::write(&src3, b"book three").unwrap();
    let cover_png = dir.path().join("big_cover.png");
    image::RgbImage::from_pixel(900, 1200, image::Rgb([30, 80, 140]))
        .save(&cover_png)
        .unwrap();
    let id1 = bindery_catalogue::add(
        &lib,
        &src1,
        &bindery_catalogue::Import {
            title: "Alpha".into(),
            authors: vec!["A".into()],
            fields: BTreeMap::from([("tags".into(), "SciFi".into())]),
            cover: Some(fs::read(&cover_png).unwrap()),
        },
    )
    .unwrap();
    let id2 = bindery_catalogue::add(
        &lib,
        &src2,
        &bindery_catalogue::Import {
            title: "Beta".into(),
            authors: vec!["B".into()],
            fields: BTreeMap::new(),
            cover: None,
        },
    )
    .unwrap();
    let id3 = bindery_catalogue::add(
        &lib,
        &src3,
        &bindery_catalogue::Import {
            title: "Gamma".into(),
            authors: vec!["C".into()],
            fields: BTreeMap::new(),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1200., 800.));
    rt.state.images = Some(rune::ImageCache::new(std::sync::Arc::new(|| {})));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id1));
    wait_cover(&mut rt.state);
    assert!(rt.state.cover.is_some());
    assert!(rt.state.cover_full.is_none());

    // 1. Cover lightbox loads full-resolution cover image (distinct from scaled thumbnail) and clears on close.
    rt.state.open_cover_lightbox();
    assert!(rt.state.cover_lightbox);
    let full = rt
        .state
        .cover_full
        .as_ref()
        .expect("cover_full must be loaded for lightbox");
    assert_ne!(
        full.id(),
        rt.state.cover.as_ref().unwrap().id(),
        "lightbox must use full-res image instead of scaled sidebar thumbnail"
    );
    rt.state.close_cover_lightbox();
    assert!(!rt.state.cover_lightbox);
    assert!(rt.state.cover_full.is_none());

    // 2. reveal_library_book clears bulk_panel.
    rt.state.bulk_panel = Some(BulkPanel::Remove);
    rt.state.reveal_library_book(id2);
    assert_eq!(rt.state.bulk_panel, None);

    // 3. Selection order preserved for book merge (first selected = target, rest in order).
    rt.state.clear_selection();
    rt.state.toggle_book_checked(id3);
    rt.state.toggle_book_checked(id1);
    rt.state.toggle_book_checked(id2);
    assert_eq!(rt.state.merge_target_id(), Some(id3));
    assert_eq!(rt.state.selected_book_ids(), vec![id3, id1, id2]);
    rt.state.toggle_book_checked(id3);
    assert_eq!(rt.state.merge_target_id(), Some(id1));
    assert_eq!(rt.state.selected_book_ids(), vec![id1, id2]);

    // 4. calibre://view-book and calibre://show-note URL parsing & handling.
    assert_eq!(
        crate::parse_calibre_url("calibre://view-book/_/1/TXT").unwrap(),
        crate::CalibreUrlAction::ViewBook {
            library: None,
            book_id: 1,
            format: Some("TXT".into()),
        }
    );
    assert_eq!(
        crate::parse_calibre_url("calibre://show-note/_/tags/val_SciFi").unwrap(),
        crate::CalibreUrlAction::ShowNote {
            library: None,
            category: "tags".into(),
            item: crate::CalibreNoteItem::Value("SciFi".into()),
        }
    );
    assert_eq!(
        crate::parse_calibre_url("calibre://show-note/_/tags/hex_5363694669").unwrap(),
        crate::CalibreUrlAction::ShowNote {
            library: None,
            category: "tags".into(),
            item: crate::CalibreNoteItem::Value("SciFi".into()),
        }
    );
    rt.state
        .handle_calibre_url(&format!("calibre://view-book/_/{id1}/TXT"));
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(rt.state.pending_view_book, Some(id1));
    rt.state.pending_view_book = None;
    rt.state
        .handle_calibre_url("calibre://show-note/_/tags/val_SciFi");
    drain_ui_job(&mut rt);
    assert!(
        rt.state
            .category_meta_dialog
            .as_ref()
            .is_some_and(|d| d.kind == crate::CategoryMetaKind::Note
                && d.field == "tags"
                && d.value == "SciFi")
    );
    rt.state.category_meta_dialog = None;

    // 5. Composite custom column allows multiple/tag-like toggle in Tools -> Columns.
    rt.state.open_tools();
    rt.state.set_tools_tab(crate::tools::Tab::Columns);
    click(&mut rt, "col-type-trigger");
    click(&mut rt, "col-type-option-composite");
    assert!(
        rt.find("multiple-values").is_some(),
        "composite custom columns must expose multiple/tag-like switch"
    );
    rt.state.close_tools();

    // 6. bulk_convert_and_add re-converts books that already have the target format (archiving original).
    rt.state.clear_selection();
    rt.state.toggle_book_checked(id1);
    rt.state.bulk_convert_and_add("txt");
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    assert!(rt.state.message.contains("Converted 1 book to TXT"));

    // 7. queue_startup_files accepts directory paths (matching handle_open_files).
    let folder = dir.path().join("import_dir");
    fs::create_dir(&folder).unwrap();
    rt.state.pending_external_files.clear();
    rt.state.queue_startup_files(vec![folder.clone()]);
    assert_eq!(rt.state.pending_external_files, vec![folder]);

    // 8. leave_transient_screens calls finish_duplicate_review() instead of dropping status silently.
    let existing = dir.path().join("ExistingDup.txt");
    fs::write(&existing, b"existing body").unwrap();
    bindery_catalogue::import_file(&lib, &existing).unwrap();
    let fresh = dir.path().join("fresh_dup_test.txt");
    fs::write(&fresh, b"fresh body").unwrap();
    let batch = crate::duplicates::Batch::read(&lib, vec![fresh, existing]);
    rt.state.apply_update(
        Ok(crate::Update::Duplicates(
            Library::open(&lib).unwrap(),
            batch,
        )),
        None,
    );
    assert!(rt.state.duplicate_review.is_some());
    rt.state.clear_message();
    rt.state.leave_transient_screens();
    assert!(rt.state.duplicate_review.is_none());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Success);
    assert!(
        rt.state.message.contains("Added 1 book") && rt.state.message.contains("Skipped 1"),
        "leave_transient_screens must run finish_duplicate_review(), got: {}",
        rt.state.message
    );
}

#[test]
fn pass2_desktop_audit_and_calibre_v9_21_regressions() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    let f1 = dir.path().join("alpha.txt");
    fs::write(&f1, b"alpha body").unwrap();
    let id1 = bindery_catalogue::add(
        &lib,
        &f1,
        &bindery_catalogue::Import {
            title: "alpha title".into(),
            authors: vec!["Author One".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Custom columns: notable text (#mytag), non-notable rating (#half with half-stars),
    // whole-star rating (#whole), non-editable composite (#comp).
    bindery_catalogue::custom::create(&lib, "mytag", "My Tag", "text", true, serde_json::json!({}))
        .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "half",
        "Half Rating",
        "rating",
        false,
        serde_json::json!({"allow_half_stars": true}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "whole",
        "Whole Rating",
        "rating",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "comp",
        "Computed",
        "composite",
        false,
        serde_json::json!({"composite_template": "{title}"}),
    )
    .unwrap();

    let mut rt = test_runtime((1200., 860.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.select(Some(id1));

    // 1. calibre://show-note: _custom -> #custom, non-notable custom column rejected, id_<digits> parsed.
    assert_eq!(
        crate::parse_calibre_url("calibre://show-note/_/_mytag/val_Special").unwrap(),
        crate::CalibreUrlAction::ShowNote {
            library: None,
            category: "_mytag".into(),
            item: crate::CalibreNoteItem::Value("Special".into()),
        }
    );
    assert_eq!(
        crate::parse_calibre_url("calibre://show-note/_/tags/id_42").unwrap(),
        crate::CalibreUrlAction::ShowNote {
            library: None,
            category: "tags".into(),
            item: crate::CalibreNoteItem::Id(42),
        }
    );

    rt.state
        .handle_calibre_url("calibre://show-note/_/_mytag/val_Special");
    drain_ui_job(&mut rt);
    assert!(rt.state.category_meta_dialog.as_ref().is_some_and(|d| {
        d.kind == crate::CategoryMetaKind::Note && d.field == "#mytag" && d.value == "Special"
    }));
    rt.state.category_meta_dialog = None;

    rt.state
        .handle_calibre_url("calibre://show-note/_/_half/val_5");
    assert!(
        rt.state.category_meta_dialog.is_none(),
        "non-notable custom rating column must not open note dialog"
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

    rt.state
        .handle_calibre_url("calibre://show-note/_/_comp/val_alpha");
    assert!(
        rt.state.category_meta_dialog.is_none(),
        "non-notable composite column must not open note dialog"
    );
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

    rt.state
        .handle_calibre_url("calibre://show-note/_/authors/id_1");
    drain_ui_job(&mut rt);
    assert!(rt.state.category_meta_dialog.as_ref().is_some_and(|d| {
        d.kind == crate::CategoryMetaKind::Note && d.field == "authors" && !d.value.is_empty()
    }));
    rt.state.category_meta_dialog = None;

    rt.state
        .handle_calibre_url("calibre://show-note/_/tags/id_42");
    assert!(rt.state.category_meta_dialog.is_none());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);
    assert!(rt.state.message.contains("#42"));

    // 2. Native menu modal guards: shortcuts_open, cover_lightbox, bulk.confirm, duplicate_review.
    rt.state.shortcuts_open = true;
    let before_details = rt.state.details_visible;
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-toggle-details", tx)));
    assert_eq!(rt.state.details_visible, before_details);
    // menu-shortcuts closes shortcuts_open when no other modal is open.
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-shortcuts", tx)));
    assert!(!rt.state.shortcuts_open);

    // cover_lightbox blocks both regular menu actions and menu-shortcuts.
    rt.state.cover_lightbox = true;
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-toggle-details", tx)));
    assert_eq!(rt.state.details_visible, before_details);
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-shortcuts", tx)));
    assert!(!rt.state.shortcuts_open);
    rt.state.cover_lightbox = false;

    // bulk.confirm blocks native menu actions.
    rt.state.tools.bulk.confirm = Some((
        vec![id1],
        bindery_catalogue::bulk::BulkEdit::default(),
        vec!["Test".into()],
    ));
    rt.update(|s, tx| assert!(crate::trigger_native_menu(s, "menu-refresh", tx)));
    assert!(!rt.state.busy);
    rt.state.tools.bulk.confirm = None;

    // duplicate_review blocks non-navigating menu actions (refresh, embed, recount, open/add, etc.).
    rt.state.duplicate_review = Some(crate::duplicates::Batch::default());
    for cmd in [
        "menu-open-library",
        "menu-create-library",
        "menu-add-books",
        "menu-add-folder",
        "menu-refresh",
        "menu-view-book",
        "menu-embed-metadata",
        "menu-recount-pages",
        "menu-save-disk",
        "menu-reveal-folder",
        "menu-copy-metadata",
    ] {
        rt.update(|s, tx| assert!(crate::trigger_native_menu(s, cmd, tx)));
        assert!(
            !rt.state.busy,
            "{cmd} must be blocked during duplicate_review"
        );
        assert!(
            rt.file_dialog().is_none(),
            "{cmd} must not open file dialog during duplicate_review"
        );
        assert!(
            rt.state.duplicate_review.is_some(),
            "{cmd} must leave duplicate_review open"
        );
    }
    rt.state.duplicate_review = None;

    // 3. Bulk Edit custom rating allow_half_stars renders Select (0.5★..5★) instead of whole-star segmented.
    rt.state.open_bulk_editor();
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::Custom;
    rt.invalidate();
    rt.frame(0.5);
    assert!(
        rt.find("bulk-custom-rating-#half-trigger").is_some(),
        "allow_half_stars custom rating must render Select trigger in Bulk Edit"
    );
    assert!(
        rt.find("bulk-custom-rating-#whole/segment0").is_some(),
        "whole-star custom rating must continue rendering segmented control"
    );
    click(&mut rt, "bulk-custom-rating-#half-trigger");
    click(&mut rt, "bulk-custom-rating-#half-option-5");
    assert_eq!(
        rt.state
            .tools
            .bulk
            .custom_values
            .get("#half")
            .map(|t| t.text.as_str()),
        Some("5")
    );
    let cols = rt.state.library.as_ref().unwrap().custom_columns.clone();
    let (spec, summary) = rt.state.tools.bulk.build_spec_with_columns(&cols);
    assert_eq!(spec.custom.get("#half").map(String::as_str), Some("5"));
    assert!(summary.iter().any(|s| s.contains("2.5★")));

    // 4. Bulk Search & Replace empty-search case-transform step (non-regex + replace_func).
    rt.state.tools.bulk.tab = crate::bulk_edit::BulkTab::SearchReplace;
    rt.state.tools.bulk.sr_field = "title".into();
    rt.state.tools.bulk.sr_search = TextEdit::new("");
    rt.state.tools.bulk.sr_replace = TextEdit::new("");
    rt.state.tools.bulk.sr_regex = false;
    rt.state.tools.bulk.sr_replace_func = Some(bindery_catalogue::bulk::TitleCase::Upper);
    rt.state.tools.bulk.sr_preset_name = TextEdit::new("Upper Title");
    rt.invalidate();
    rt.frame(0.5);
    assert_eq!(rt.state.tools.bulk.collect_sr_steps().len(), 1);
    rt.state.preview_bulk_sr();
    drain_ui_job(&mut rt);
    assert_eq!(rt.state.tools.bulk.sr_preview.len(), 1);
    assert_eq!(rt.state.tools.bulk.sr_preview[0].2, "ALPHA TITLE");

    // Adding the empty-search step pushes it once and clears sr_replace_func so it does not duplicate.
    rt.state.add_sr_step();
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 1);
    assert!(rt.state.tools.bulk.sr_replace_func.is_none());
    assert_eq!(rt.state.tools.bulk.collect_sr_steps().len(), 1);

    // Regex mode with empty search and case transform remains invalid.
    rt.state.tools.bulk.sr_steps.clear();
    rt.state.tools.bulk.sr_regex = true;
    rt.state.tools.bulk.sr_replace_func = Some(bindery_catalogue::bulk::TitleCase::Upper);
    assert!(rt.state.tools.bulk.collect_sr_steps().is_empty());
    rt.state.add_sr_step();
    assert!(rt.state.tools.bulk.sr_steps.is_empty());
    assert_eq!(rt.state.message_level, crate::theme::StatusLevel::Error);

    // 5. set_library allows #comp as searchable sr_field, but keeps sr_dest and step destinations editable-only.
    rt.state.tools.bulk.sr_field = "#comp".into();
    rt.state.tools.bulk.sr_dest = Some("#comp".into());
    rt.state.tools.bulk.sr_steps = vec![
        bindery_catalogue::bulk::SearchReplaceStep {
            field: "#comp".into(),
            search: "a".into(),
            ..Default::default()
        },
        bindery_catalogue::bulk::SearchReplaceStep {
            field: "#mytag".into(),
            destination: Some("#comp".into()),
            search: "a".into(),
            ..Default::default()
        },
        bindery_catalogue::bulk::SearchReplaceStep {
            field: "#comp".into(),
            destination: Some("tags".into()),
            search: "a".into(),
            ..Default::default()
        },
        bindery_catalogue::bulk::SearchReplaceStep {
            field: "#mytag".into(),
            search: "a".into(),
            ..Default::default()
        },
    ];
    rt.state.set_library(Library::open(&lib).unwrap());
    assert_eq!(rt.state.tools.bulk.sr_field, "#comp");
    assert_eq!(rt.state.tools.bulk.sr_dest.as_deref(), Some("title"));
    assert_eq!(rt.state.tools.bulk.sr_steps.len(), 2);
    assert_eq!(rt.state.tools.bulk.sr_steps[0].field, "#comp");
    assert_eq!(
        rt.state.tools.bulk.sr_steps[0].destination.as_deref(),
        Some("tags")
    );
    assert_eq!(rt.state.tools.bulk.sr_steps[1].field, "#mytag");
}

#[test]
fn add_sr_step_non_empty_literal_with_case_func_clears_draft_without_phantom_step() {
    let mut state = State::default();
    state.tools.bulk.sr_field = "title".into();
    state.tools.bulk.sr_search = TextEdit::new("foo");
    state.tools.bulk.sr_replace = TextEdit::new("bar");
    state.tools.bulk.sr_regex = false;
    state.tools.bulk.sr_replace_func = Some(bindery_catalogue::bulk::TitleCase::Upper);

    state.add_sr_step();

    assert_eq!(state.tools.bulk.sr_steps.len(), 1);
    assert_eq!(
        state.tools.bulk.sr_steps[0].replace_func,
        Some(bindery_catalogue::bulk::TitleCase::Upper)
    );
    assert!(state.tools.bulk.sr_replace_func.is_none());
    assert!(!state.tools.bulk.has_active_sr_input());
    assert_eq!(state.tools.bulk.collect_sr_steps().len(), 1);
}

#[test]
fn tag_browser_custom_rating_omits_manage_link() {
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("Lib");
    bindery_catalogue::create(&lib).unwrap();
    bindery_catalogue::custom::create(
        &lib,
        "crating",
        "Custom Rating",
        "rating",
        false,
        serde_json::json!({}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "genre", "Genre", "text", false, serde_json::json!({}))
        .unwrap();
    let src = dir.path().join("book.txt");
    fs::write(&src, b"chapter one").unwrap();
    bindery_catalogue::add(
        &lib,
        &src,
        &bindery_catalogue::Import {
            title: "Rated Book".into(),
            authors: vec!["Author One".into()],
            fields: BTreeMap::from([
                ("tags".into(), "SciFi".into()),
                ("#crating".into(), "4".into()),
                ("#genre".into(), "Fiction".into()),
            ]),
            cover: None,
        },
    )
    .unwrap();

    let mut rt = test_runtime((1280., 900.));
    rt.state.set_library(Library::open(&lib).unwrap());
    rt.state.tag_browser_open = true;
    rt.state.tag_browser_expanded.insert("#crating".into());
    rt.state.tag_browser_expanded.insert("#genre".into());
    rt.state.tag_browser_expanded.insert("tags".into());
    rt.invalidate();
    rt.frame(0.5);

    for (key, expect_link) in [
        ("tb-item-#crating-0", false),
        ("tb-item-#genre-0", true),
        ("tb-item-tags-0", true),
    ] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing `{key}`"));
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(0.5);
        let menu = rt
            .popup_menu()
            .unwrap_or_else(|| panic!("missing context menu for `{key}`"));
        assert_eq!(
            menu.find("manage-link").is_some(),
            expect_link,
            "`{key}` manage-link presence mismatch"
        );
        rt.resolve_popup(None).unwrap();
        rt.frame(0.5);
    }
}

#[test]
fn pass4_calibre_url_hex_ids_virtual_library_sentinels_and_cross_library_errors() {
    use crate::{CalibreNoteItem, CalibreUrlAction, Update, parse_calibre_url};

    // 1. Calibre v9.21.0 `_hex_-<hex>` library IDs and paths decode across all URL actions.
    // "My Lib" -> 4d79204c6962, "/tmp/Lib" -> 2f746d702f4c6962, "Sci-Fi" -> 5363692d4669.
    assert_eq!(
        parse_calibre_url("calibre://switch-library/_hex_-4d79204c6962").unwrap(),
        CalibreUrlAction::SwitchLibrary {
            library: "My Lib".into(),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://switch-library-by-path/_hex_-2f746d702f4c6962").unwrap(),
        CalibreUrlAction::SwitchLibraryByPath {
            path: PathBuf::from("/tmp/Lib"),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://switch-library-by-path/?path=_hex_-2f746d702f4c6962").unwrap(),
        CalibreUrlAction::SwitchLibraryByPath {
            path: PathBuf::from("/tmp/Lib"),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://book-details/_hex_-4d79204c6962/15").unwrap(),
        CalibreUrlAction::BookDetails {
            library: Some("My Lib".into()),
            book_id: 15,
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://view-book/_hex_-4d79204c6962/15/EPUB").unwrap(),
        CalibreUrlAction::ViewBook {
            library: Some("My Lib".into()),
            book_id: 15,
            format: Some("EPUB".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://show-note/_hex_-4d79204c6962/tags/val_SciFi").unwrap(),
        CalibreUrlAction::ShowNote {
            library: Some("My Lib".into()),
            category: "tags".into(),
            item: CalibreNoteItem::Value("SciFi".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://show-book/_hex_-4d79204c6962/42?virtual_library=Sci-Fi")
            .unwrap(),
        CalibreUrlAction::ShowBook {
            library: Some("My Lib".into()),
            book_ids: vec![42],
            virtual_library: Some("Sci-Fi".into()),
        }
    );
    assert_eq!(
        parse_calibre_url(
            "calibre://show-book/_/42?encoded_virtual_library=5363692d4669&virtual_library=Other"
        )
        .unwrap(),
        CalibreUrlAction::ShowBook {
            library: None,
            book_ids: vec![42],
            virtual_library: Some("Sci-Fi".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/_hex_-4d79204c6962?q=dune&virtual_library=_").unwrap(),
        CalibreUrlAction::Search {
            library: Some("My Lib".into()),
            query: "dune".into(),
            virtual_library: Some("_".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/_?q=dune&encoded_virtual_library=5363692d4669")
            .unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: "dune".into(),
            virtual_library: Some("Sci-Fi".into()),
        }
    );
    assert_eq!(
        parse_calibre_url("calibre://search/_?q=dune&virtual_library=-").unwrap(),
        CalibreUrlAction::Search {
            library: None,
            query: "dune".into(),
            virtual_library: Some("-".into()),
        }
    );
    assert!(parse_calibre_url("calibre://show-book/_/42?encoded_virtual_library=zz").is_err());
    assert!(parse_calibre_url("calibre://search/_?encoded_virtual_library=zz").is_err());

    // 2. End-to-end `search` & `show-book` virtual_library / encoded_virtual_library / `_` / `-`.
    let work = tempfile::tempdir().unwrap();
    let lib_a = work.path().join("LibA");
    let lib_b = work.path().join("LibB");
    bindery_catalogue::create(&lib_a).unwrap();
    bindery_catalogue::create(&lib_b).unwrap();

    let add = |root: &std::path::Path, file: &str, title: &str, tags: &str| {
        let p = work.path().join(file);
        fs::write(&p, title).unwrap();
        bindery_catalogue::add(
            root,
            &p,
            &bindery_catalogue::Import {
                title: title.into(),
                authors: vec!["Author".into()],
                fields: [("tags".into(), tags.into())].into_iter().collect(),
                cover: None,
            },
        )
        .unwrap()
    };
    let id_scifi = add(&lib_a, "dune.txt", "Dune", "SciFi");
    let id_classic = add(&lib_a, "pride.txt", "Pride", "Classic");
    let _id_b = add(&lib_b, "odyssey.txt", "Odyssey", "Epic");
    bindery_catalogue::saved::update_virtual_library(&lib_a, "Sci-Fi", Some("tags:=SciFi"))
        .unwrap();
    bindery_catalogue::saved::update_virtual_library(&lib_a, "Classic", Some("tags:=Classic"))
        .unwrap();

    let lib_a_canon = lib_a.canonicalize().unwrap();
    let lib_b_canon = lib_b.canonicalize().unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib_b_canon).unwrap());
    state.set_library(Library::open(&lib_a_canon).unwrap());

    // `search` with `virtual_library=...` and `encoded_virtual_library=...`
    state.handle_calibre_url("calibre://search/_?q=&virtual_library=Sci-Fi");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id_scifi
    );

    // "Classic" -> 436c6173736963
    state.handle_calibre_url("calibre://search/_?q=&encoded_virtual_library=436c6173736963");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Classic"));
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id_classic
    );

    // `search` with `virtual_library=_` preserves currently active VL without looking up "_".
    state.handle_calibre_url("calibre://search/_?q=Pride&virtual_library=_");
    assert_eq!(state.active_virtual_library.as_deref(), Some("Classic"));
    assert_eq!(state.message_level, crate::theme::StatusLevel::Info);
    assert!(state.message.is_empty());
    assert_eq!(state.matches.len(), 1);

    // `search` with `virtual_library=-` clears currently active VL.
    state.handle_calibre_url("calibre://search/_?q=Dune&virtual_library=-");
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.matches.len(), 1);
    assert_eq!(
        state.library.as_ref().unwrap().books[state.matches[0]].id,
        id_scifi
    );

    // `show-book` with `virtual_library=...` activates the VL and selects the book.
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_scifi}?virtual_library=Sci-Fi"
    ));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert_eq!(state.selected, Some(id_scifi));

    // `show-book` with `encoded_virtual_library=...` ("Classic" -> 436c6173736963).
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_classic}?encoded_virtual_library=436c6173736963"
    ));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Classic"));
    assert_eq!(state.selected, Some(id_classic));

    // `show-book` with `virtual_library=_` preserves the active VL when the book matches.
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_classic}?virtual_library=_"
    ));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Classic"));
    assert_eq!(state.selected, Some(id_classic));
    assert!(state.message.is_empty());

    // `show-book` with `virtual_library=-` clears the active VL.
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_classic}?virtual_library=-"
    ));
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.selected, Some(id_classic));

    // `show-book` with a VL that excludes the target book clears the VL so the book is revealed.
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_scifi}?virtual_library=Classic"
    ));
    assert_eq!(state.active_virtual_library, None);
    assert_eq!(state.selected, Some(id_scifi));

    // `show-book` with an unknown VL reports an error without mutating active VL or selection.
    state.handle_calibre_url("calibre://search/_?q=&virtual_library=Sci-Fi");
    state.handle_calibre_url(&format!(
        "calibre://show-book/_/{id_classic}?virtual_library=NoSuchVL"
    ));
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
    assert!(state.message.contains("NoSuchVL"));
    assert_eq!(state.active_virtual_library.as_deref(), Some("Sci-Fi"));
    assert_eq!(state.selected, Some(id_scifi));

    // 3. Cross-library `calibre://` URL errors are preserved when `Update::Catalogue` arrives,
    //    and `_hex_-<hex>` library IDs resolve cross-library targets ("LibB" -> 4c696242).
    state.clear_message();
    state.handle_calibre_url("calibre://show-book/_hex_-4c696242/999999");
    assert!(state.busy);
    state.busy = false;
    state.job.cancel();
    state.apply_update(
        Ok(Update::Catalogue(
            Library::open(&lib_b_canon).unwrap(),
            String::new(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(
        state.library.as_ref().map(|l| l.root.as_path()),
        Some(lib_b_canon.as_path())
    );
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
    assert!(
        state.message.contains("#999999"),
        "expected cross-library show-book error to be preserved, got: {:?}",
        state.message
    );

    // Normal library switch without a pending calibre action still clears stale error status.
    state.apply_update(
        Ok(Update::Catalogue(
            Library::open(&lib_a_canon).unwrap(),
            String::new(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(
        state.library.as_ref().map(|l| l.root.as_path()),
        Some(lib_a_canon.as_path())
    );
    assert!(state.message.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Info);

    // Failing cross-library `calibre://show-note` preserves its error when LibB finishes opening.
    state.handle_calibre_url("calibre://show-note/LibB/tags/id_99999");
    assert!(state.busy);
    state.busy = false;
    state.job.cancel();
    state.apply_update(
        Ok(Update::Catalogue(
            Library::open(&lib_b_canon).unwrap(),
            String::new(),
            crate::theme::StatusLevel::Info,
        )),
        None,
    );
    assert_eq!(
        state.library.as_ref().map(|l| l.root.as_path()),
        Some(lib_b_canon.as_path())
    );
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
    assert!(
        state.message.contains("#99999"),
        "expected cross-library show-note error to be preserved, got: {:?}",
        state.message
    );
}

#[test]
fn pass6_bulk_transform_whitespace_sr_languages_composite_series_and_step_validation() {
    let (_dir, lib) = make_library(2);
    bindery_catalogue::custom::create(
        &lib,
        "comp",
        "Composite",
        "composite",
        false,
        serde_json::json!({"composite_template": "{title}"}),
    )
    .unwrap();
    bindery_catalogue::custom::create(&lib, "notes", "Notes", "text", false, serde_json::json!({}))
        .unwrap();

    let mut state = State::default();
    state.set_library(Library::open(&lib).unwrap());
    state.open_bulk_editor();

    // Issue 8: Transform rules preserve whitespace for Has/NotHas/Matches/NotMatches,
    // while trimming for OneOf/NotOneOf.
    state.tools.bulk.tr_target = crate::bulk_edit::TransformTarget::Tags;
    state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Split;
    state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::Has;
    state.tools.bulk.tr_query = TextEdit::new(" - ");
    state.tools.bulk.tr_replace = TextEdit::new(" - ");
    state.add_tr_rule();
    assert_eq!(state.tools.bulk.tr_tags.len(), 1);
    assert_eq!(state.tools.bulk.tr_tags[0].query, " - ");

    state.tools.bulk.tr_action = bindery_catalogue::bulk::TransformAction::Lower;
    state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::Has;
    state.tools.bulk.tr_query = TextEdit::new(" ");
    state.add_tr_rule();
    assert_eq!(state.tools.bulk.tr_tags.len(), 2);
    assert_eq!(state.tools.bulk.tr_tags[1].query, " ");

    state.tools.bulk.tr_match = bindery_catalogue::bulk::TransformMatch::OneOf;
    state.tools.bulk.tr_query = TextEdit::new("   ");
    state.add_tr_rule();
    assert_eq!(state.tools.bulk.tr_tags.len(), 2);
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    state.tools.bulk.tr_query = TextEdit::new("  sci-fi  ");
    state.add_tr_rule();
    assert_eq!(state.tools.bulk.tr_tags.len(), 3);
    assert_eq!(state.tools.bulk.tr_tags[2].query, "sci-fi");
    state.tools.bulk.tr_tags.clear();

    // Issue 9: languages is searchable/writable and #composite is searchable (not writable)
    // without resetting saved Calibre presets targeting #composite as search_field.
    state.tools.bulk.sr_saved_loaded = true;
    state.tools.bulk.sr_saved_queries = vec![
        bindery_catalogue::bulk::SavedSearchReplace {
            name: "CompositeToNotes".into(),
            step: bindery_catalogue::bulk::SearchReplaceStep {
                field: "#comp".into(),
                destination: Some("#notes".into()),
                search: "Book".into(),
                replace: "Volume".into(),
                ..Default::default()
            },
        },
        bindery_catalogue::bulk::SavedSearchReplace {
            name: "LanguagesCleanup".into(),
            step: bindery_catalogue::bulk::SearchReplaceStep {
                field: "languages".into(),
                destination: None,
                search: "eng".into(),
                replace: "fra".into(),
                ..Default::default()
            },
        },
    ];
    state.load_sr_preset("CompositeToNotes");
    assert_eq!(state.tools.bulk.sr_field, "#comp");
    assert_eq!(state.tools.bulk.sr_dest.as_deref(), Some("#notes"));
    assert!(
        state.message.is_empty(),
        "loading #composite source preset must not warn/reset: {}",
        state.message
    );
    state.append_selected_sr_preset();
    assert_eq!(state.tools.bulk.sr_steps.len(), 1);
    assert_eq!(state.tools.bulk.sr_steps[0].field, "#comp");

    // #composite as destination is rejected when adding a step.
    state.tools.bulk.sr_steps.clear();
    state.tools.bulk.sr_field = "#comp".into();
    state.tools.bulk.sr_dest = None;
    state.tools.bulk.sr_search = TextEdit::new("Book");
    state.add_sr_step();
    assert!(state.tools.bulk.sr_steps.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    // Issue 10: Invalid / negative series_start and series_step are rejected, not silently ignored.
    state.tools.bulk.sr_field = "title".into();
    state.tools.bulk.sr_search = TextEdit::new("");
    state.tools.bulk.series = TextEdit::new("Foundation");
    state.tools.bulk.auto_number_series = true;
    for bad in ["abc", "NaN", "-1"] {
        state.tools.bulk.series_start.edit_mut().text = bad.into();
        state.tools.bulk.series_step.edit_mut().text = String::new();
        state.preview_bulk_edit();
        assert!(state.tools.bulk.confirm.is_none());
        assert_eq!(
            state.message_level,
            crate::theme::StatusLevel::Error,
            "series_start={bad:?} must error"
        );
    }
    state.tools.bulk.series_start.edit_mut().text = "0".into();
    for bad in ["xyz", "inf", "-0.5"] {
        state.tools.bulk.series_step.edit_mut().text = bad.into();
        state.preview_bulk_edit();
        assert!(state.tools.bulk.confirm.is_none());
        assert_eq!(
            state.message_level,
            crate::theme::StatusLevel::Error,
            "series_step={bad:?} must error"
        );
    }
    state.tools.bulk.series_step.edit_mut().text = "0".into();
    state.preview_bulk_edit();
    assert!(state.tools.bulk.confirm.is_some());
    state.tools.bulk.confirm = None;
    state.tools.bulk.series = TextEdit::new("");
    state.tools.bulk.auto_number_series = false;

    // Issue 11: validate_sr_step enforces regex syntax, template syntax, and identifier sub-keys.
    state.tools.bulk.sr_field = "title".into();
    state.tools.bulk.sr_dest = None;
    state.tools.bulk.sr_regex = true;
    state.tools.bulk.sr_search = TextEdit::new("[unclosed");
    state.add_sr_step();
    assert!(state.tools.bulk.sr_steps.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    state.tools.bulk.sr_field = crate::bulk_edit::SR_TEMPLATE_FIELD.into();
    state.tools.bulk.sr_dest = Some("title".into());
    state.tools.bulk.sr_template = TextEdit::new("{title");
    state.tools.bulk.sr_regex = false;
    state.tools.bulk.sr_search = TextEdit::new("a");
    state.add_sr_step();
    assert!(state.tools.bulk.sr_steps.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    state.tools.bulk.sr_field = "identifiers".into();
    state.tools.bulk.sr_dest = None;
    state.tools.bulk.sr_src_ident = TextEdit::new("isbn");
    state.tools.bulk.sr_dst_ident = TextEdit::new("");
    state.tools.bulk.sr_search = TextEdit::new("1");
    state.add_sr_step();
    assert!(state.tools.bulk.sr_steps.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    state.tools.bulk.sr_dst_ident = TextEdit::new("*");
    state.add_sr_step();
    assert!(state.tools.bulk.sr_steps.is_empty());
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);
}

#[test]
fn convergence_desktop_sr_presets_calibre_url_tag_browser_and_attachments() {
    let (_dir, lib_path) = make_library(1);
    bindery_catalogue::custom::create(
        &lib_path,
        "est",
        "Estimate",
        "composite",
        false,
        serde_json::json!({
            "composite_template": "100 pages",
            "composite_sort": "number",
            "make_category": true
        }),
    )
    .unwrap();
    bindery_catalogue::custom::create(
        &lib_path,
        "dtcomp",
        "DateComp",
        "composite",
        false,
        serde_json::json!({
            "composite_template": "2024-05-10 14:30:00",
            "composite_sort": "date",
            "make_category": true
        }),
    )
    .unwrap();
    let db = rusqlite::Connection::open(lib_path.join("metadata.db")).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO preferences(key, val) VALUES ('categories_using_hierarchy', '[\"#est\",\"#dtcomp\"]')",
        [],
    )
    .unwrap();
    drop(db);

    let lib = Library::open(&lib_path).unwrap();
    // 1. user_categories is always hierarchical even without categories_using_hierarchy.
    assert!(lib.is_hierarchical("user_categories"));
    assert!(crate::catalogue::is_category_hierarchical(
        &lib,
        "user_categories",
        None
    ));
    // 2. composite_sort == "number" / "date" are not split hierarchically and quote non-numeric/date values.
    let est_col = lib.custom_columns.iter().find(|c| c.key == "#est").unwrap();
    let dt_col = lib
        .custom_columns
        .iter()
        .find(|c| c.key == "#dtcomp")
        .unwrap();
    assert!(!crate::catalogue::is_category_hierarchical(
        &lib,
        "#est",
        Some(est_col)
    ));
    assert!(!crate::catalogue::is_category_hierarchical(
        &lib,
        "#dtcomp",
        Some(dt_col)
    ));
    assert_eq!(crate::catalogue::tag_query(&lib, "#est", "42"), "#est:=42");
    assert_eq!(
        crate::catalogue::tag_query(&lib, "#est", "100 pages"),
        "#est:\"=100 pages\""
    );
    assert!(
        lib.search_checked(&crate::catalogue::tag_query(&lib, "#est", "100 pages"))
            .unwrap()
            .matches(&lib.books[0])
    );
    let dt_q = crate::catalogue::tag_query(&lib, "#dtcomp", "2024-05-10 14:30:00");
    assert!(
        lib.search_checked(&dt_q).unwrap().matches(&lib.books[0]),
        "date composite query must match: {dt_q}"
    );

    // 3. calibre://switch-library-by-path decodes percent-encoded _hex_%2D, double-slash, and multi-segment hex.
    assert_eq!(
        crate::calibre_url::parse_calibre_url(
            "calibre://switch-library-by-path/_hex_%2D2f746d702f6c6962/"
        )
        .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url(
            "calibre://switch-library-by-path/foo/_hex_-2f746d702f6c6962"
        )
        .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url(
            "calibre://switch-library-by-path//C%3A%2FUsers%2FLib"
        )
        .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("C:/Users/Lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url(
            "calibre://switch-library-by-path///server/share/Lib"
        )
        .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("//server/share/Lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//Calibre").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/Calibre")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path/foo/%2Ftmp%2Flib")
            .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//?path=/tmp/lib")
            .unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//tmp/a:b").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/tmp/a:b")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//a:b/lib").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("/a:b/lib")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//C:/").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("C:/")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path/C:/").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("C:/")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path//C:").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("C:")
        }
    );
    assert_eq!(
        crate::calibre_url::parse_calibre_url("calibre://switch-library-by-path/foo/C%3A").unwrap(),
        crate::calibre_url::CalibreUrlAction::SwitchLibraryByPath {
            path: std::path::PathBuf::from("C:")
        }
    );

    // Non-date composite_sort=="date" values and k/m/g-suffixed composite_sort=="number" values
    // match cleanly from Tag Browser queries, and authors/publisher/languages/is_names stay flat.
    assert!(!crate::catalogue::is_category_hierarchical(
        &lib, "authors", None
    ));
    assert!(!crate::catalogue::is_category_hierarchical(
        &lib,
        "publisher",
        None
    ));
    assert!(!crate::catalogue::is_category_hierarchical(
        &lib,
        "languages",
        None
    ));
    let k_q = crate::catalogue::tag_query(&lib, "#est", "10k");
    assert_eq!(k_q, "#est:\"~^10k$\"");
    assert!(lib.search_checked(&k_q).is_ok());
    let k_space_q = crate::catalogue::tag_query(&lib, "#est", "10 k");
    assert_eq!(k_space_q, "#est:\"~^10 k$\"");
    assert!(lib.search_checked(&k_space_q).is_ok());
    let kelvin_q = crate::catalogue::tag_query(&lib, "#est", "10\u{212A}");
    assert_eq!(kelvin_q, "#est:\"~^10\u{212A}$\"");
    assert!(lib.search_checked(&kelvin_q).is_ok());
    let tbd_q = crate::catalogue::tag_query(&lib, "#dtcomp", "TBD");
    assert_eq!(tbd_q, "#dtcomp:\"~^TBD$\"");
    assert!(lib.search_checked(&tbd_q).is_ok());
    let today_q = crate::catalogue::tag_query(&lib, "#dtcomp", "today");
    assert_eq!(today_q, "#dtcomp:\"~^today$\"");
    assert!(lib.search_checked(&today_q).is_ok());
    let mm_yyyy_q = crate::catalogue::tag_query(&lib, "#dtcomp", "05-2024");
    assert_eq!(mm_yyyy_q, "#dtcomp:\"~^05-2024$\"");
    assert!(lib.search_checked(&mm_yyyy_q).is_ok());

    // 4. save_sr_preset rejects empty dst_ident for identifiers destination, and current_sr_step normalizes "*".
    let mut state = State::default();
    state.set_library(lib);
    state.tools.bulk.sr_preset_name = TextEdit::new("BadIdent");
    state.tools.bulk.sr_field = "identifiers".into();
    state.tools.bulk.sr_dest = None;
    state.tools.bulk.sr_src_ident = TextEdit::new("*");
    state.tools.bulk.sr_dst_ident = TextEdit::new("");
    state.tools.bulk.sr_search = TextEdit::new("a");
    state.tools.bulk.sr_regex = true;
    assert!(state.tools.bulk.current_sr_step().src_ident.is_none());
    state.save_sr_preset();
    assert_eq!(state.message_level, crate::theme::StatusLevel::Error);

    // 5. set_library clears stale attachments when reloading while Details is hidden.
    state.details_visible = false;
    state.attachments = Some(crate::attachments::Pane::default());
    assert!(!state.should_defer_background_filter());
    state.set_library(Library::open(&lib_path).unwrap());
    assert!(state.attachments.is_none());
}
