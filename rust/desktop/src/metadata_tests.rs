//! Round-trip the Rune draft through calibre's actual remote write API. Only the server
//! process is permitted to skip the per-user single-instance check, for this empty tempdir.
use super::*;
use crate::{Library, ui};
use rune::{Env, Runtime};
use std::{
    fs,
    net::{TcpListener, TcpStream},
    process::{Child, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn with_profile(tool: &str, dir: &Path) -> std::process::Command {
    let mut cmd = command(tool).unwrap();
    cmd.env("CALIBRE_CONFIG_DIRECTORY", dir.join("config"))
        .env("CALIBRE_CACHE_DIRECTORY", dir.join("cache"))
        .env_remove("CALIBRE_OVERRIDE_DATABASE_PATH");
    cmd
}

fn start_server(work: &Path, library: &Path) -> (Server, PathBuf) {
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let log_path = work.join("server.log");
    let log = fs::File::create(&log_path).unwrap();
    let mut child = Server(
        with_profile("calibre-server", work)
            .env("CALIBRE_NO_SI_DANGER_DANGER", "1")
            .args([
                "--listen-on",
                "127.0.0.1",
                "--port",
                &addr.port().to_string(),
                "--disable-use-bonjour",
                "--enable-local-write",
            ])
            .arg(library)
            .stdout(log.try_clone().unwrap())
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(45);
    while TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err() {
        assert!(
            child.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
            "{}",
            fs::read_to_string(&log_path).unwrap()
        );
        thread::sleep(Duration::from_millis(100));
    }
    (child, PathBuf::from(format!("http://{addr}")))
}

fn seed_library(work: &Path, library: &Path) {
    const SEED: &str = r#"import io,sys
from pathlib import Path
from calibre.db.legacy import LibraryDatabase
from calibre.ebooks.metadata.book.base import Metadata
path, cover = sys.argv[1:]
owner = LibraryDatabase(path)
owner.new_api.create_custom_column('shelf', 'Shelf code', 'text', False)
owner.close()
owner = LibraryDatabase(path)
db = owner.new_api
mi = Metadata('An earlier title', ['Zeta, Ada', 'Second author'])
mi.series,mi.series_index='First series',2.5
mi.tags, mi.publisher, mi.comments, mi.languages, mi.rating=['Rare', 'Collected'], 'First press', '<p>Earlier text</p>', ['fra','eng'], 7
mi.set_identifiers({'isbn':'9780547928227','local':'keeper'})
ids,dups = db.add_books([(mi, {'TXT':io.BytesIO(b'unchanged text'), 'HTML':io.BytesIO(b'<p>unchanged markup</p>')})])
assert ids == [1] and not dups
db.set_field('authors', {1:['Zeta, Ada', 'Alpha and Bob']})
db.set_field('#shelf', {1:'H-301'})
db.set_cover({1:Path(cover).read_bytes()})
owner.close()
"#;
    let cover = work.join("original.jpg");
    image::RgbImage::from_pixel(30, 42, image::Rgb([15, 102, 70]))
        .save(&cover)
        .unwrap();
    actions::checked(
        with_profile("calibre-debug", work)
            .args(["-c", SEED, "--"])
            .arg(library)
            .arg(&cover),
    )
    .unwrap();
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
#[ignore = "requires the matching calibre distribution"]
fn metadata_and_cover_survive_real_library_round_trip() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("Archive Library");
    seed_library(work.path(), &root);
    let (_server, endpoint) = start_server(work.path(), &root);
    let mut state = State {
        images: Some(rune::ImageCache::new(Arc::new(|| {}))),
        ..State::default()
    };
    state.set_library(Library::open(&root).unwrap());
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
    assert!(original.changes().unwrap().is_empty());
    assert_eq!(original.crop_box.text, "0, 0, 30, 42");
    let original_cover = original.cover_path.clone().unwrap();
    let original_bytes = fs::read(&original_cover).unwrap();
    let previous_dir = original_cover.parent().unwrap().to_path_buf();
    check_preview(original.preview.as_ref().unwrap());

    // Cancel via the rendered control after rotating the original cover and editing a field.
    state.change_cover("rotate");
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
    assert!(rt.state.editor.is_none() && !draft.exists());
    assert_eq!(fs::read(&original_cover).unwrap(), original_bytes);
    assert_eq!(
        Library::open(&root).unwrap().books[0].title,
        "An earlier title"
    );

    let state = &mut rt.state;
    state.edit();
    // An unrelated edit must not split a pre-existing author's name at "and".
    actions::set_fields(&endpoint, 1, &[OsString::from("publisher:New press")]).unwrap();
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
    state.received_lookup(
        query.clone(),
        Downloaded {
            values: Values::from([("identifiers".into(), "google:book123".into())]),
            cover: Some(picked),
        },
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
    state.change_cover("crop");
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert!(
        changes
            .iter()
            .all(|arg| arg.to_string_lossy().split_once(':').is_some())
    );
    assert_eq!(fs::read(&original_cover).unwrap(), original_bytes);
    actions::set_fields(&endpoint, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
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
    state.change_cover("rotate");
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    actions::set_fields(&endpoint, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    let refreshed = state.cover.as_ref().unwrap();
    check_preview(refreshed);
    assert_eq!(refreshed.intrinsic_size(), Some([50.0, 35.0]));
    assert_ne!(refreshed.id(), old_preview.id());
    state.edit();
    state.set_cover_draft(None);
    let changes = state.editor.as_ref().unwrap().changes().unwrap();
    assert_eq!(changes, [OsString::from("cover:")]);
    assert!(new_cover.exists());
    actions::set_fields(&endpoint, 1, &changes).unwrap();
    state.set_library(Library::open(&root).unwrap());
    assert!(state.book().unwrap().cover(&root).is_none());
    assert!(!new_cover.exists());
    assert_eq!(state.book().unwrap().authors, ["Second, B.", "First, A."]);
    state.edit();
    assert!(state.editor.as_ref().unwrap().preview.is_none());
}
