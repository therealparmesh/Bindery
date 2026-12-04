use super::{State, Tab, Update};
use crate::ui::{button, muted, section};
use calibre_repair::{Mode, Preview};
use rune::{El, Image, ScrollSpec, SurfaceFit, TextEdit, col, el, row, tok::Theme};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Settings {
    configured: bool,
    key: TextEdit,
}
pub(super) struct RepairTools {
    settings: Option<Settings>,
    matched: bool,
    mode: Mode,
    previews: Vec<Preview>,
    page: usize,
    artwork: Option<(Option<Image>, Image)>,
    cancel: Option<Arc<AtomicBool>>,
}
impl Default for RepairTools {
    fn default() -> Self {
        Self {
            settings: None,
            matched: false,
            mode: Mode::Merge,
            previews: vec![],
            page: 0,
            artwork: None,
            cancel: None,
        }
    }
}
impl RepairTools {
    pub(super) fn reset(&mut self) {
        if let Some(t) = self.cancel.take() {
            t.store(true, Ordering::Relaxed);
        }
        *self = Default::default();
    }
}
impl State {
    fn open_repair_settings(&mut self) {
        match calibre_providers::repair::google_key_configured() {
            Ok(configured) => {
                self.tools.repair.settings = Some(Settings {
                    configured,
                    key: TextEdit::new("").secure(),
                });
            }
            Err(error) => self.message = error,
        }
    }
    fn save_repair_key(&mut self, clear: bool) {
        let Some(settings) = &self.tools.repair.settings else {
            return;
        };
        let key = if clear { "" } else { settings.key.text.trim() };
        if !clear && key.is_empty() {
            return;
        }
        match calibre_providers::repair::set_google_key(key) {
            Ok(()) => {
                self.tools.repair.settings = None;
                self.message = if clear {
                    "Google Books API key cleared."
                } else {
                    "Google Books API key saved."
                }
                .into();
            }
            Err(error) => self.message = error,
        }
    }
    fn preview_repair(&mut self) {
        let (Some(path), Some(library)) = (self.root(), &self.library) else {
            return;
        };
        let pane = &mut self.tools.repair;
        let mode = pane.mode;
        let ids: Vec<i64> = if pane.matched {
            self.matches.iter().map(|&i| library.books[i].id).collect()
        } else {
            self.selected.into_iter().collect()
        };
        if ids.is_empty() {
            self.message = "Select a book or choose matching books.".into();
            return;
        }
        let token = Arc::new(AtomicBool::new(false));
        pane.cancel = Some(token.clone());
        pane.previews.clear();
        pane.artwork = None;
        pane.page = 0;
        self.run("Looking up ebook editions…", move || {
            Ok(Update::Repair(
                path.clone(),
                calibre_repair::preview(&path, &ids, mode, &token),
            ))
        });
    }
    pub(crate) fn received_repair(&mut self, path: PathBuf, result: crate::Result<Vec<Preview>>) {
        let cancelled = self
            .tools
            .repair
            .cancel
            .take()
            .is_none_or(|t| t.load(Ordering::Relaxed));
        if cancelled || self.root() != Some(path) || !self.tools_visible {
            return;
        }
        match result {
            Ok(rows) => {
                self.message = format!("Reviewed {} books", rows.len());
                self.tools.repair.previews = rows;
                self.repair_page(0);
            }
            Err(e) => self.message = e,
        }
    }
    fn repair_page(&mut self, page: usize) {
        self.tools.repair.page = page;
        self.tools.repair.artwork = (|| {
            let preview = self.tools.repair.previews.get(page)?;
            let proposed = preview.replacement.as_ref()?;
            let cache = self.images.as_ref()?;
            let library = self.library.as_ref()?;
            let current = library
                .books
                .iter()
                .find(|b| b.id == preview.id)
                .and_then(|b| b.cover(&library.root))
                .and_then(|p| std::fs::read(p).ok())
                .map(|bytes| cache.load_scaled(bytes, 128., 2.));
            Some((current, cache.load_scaled(proposed.clone(), 128., 2.)))
        })();
    }
    fn commit_repair(&mut self) {
        let Some(root) = self.root() else { return };
        let rows = std::mem::take(&mut self.tools.repair.previews);
        self.tools.repair.page = 0;
        self.tools.repair.artwork = None;
        self.run("Applying reviewed repairs…", move || {
            let mut count = 0;
            let mut errors = vec![];
            for p in rows {
                if p.actionable() {
                    match p.apply(&root) {
                        Ok(true) => count += 1,
                        Ok(false) => {}
                        Err(e) => errors.push(format!("{}: {e}", p.title)),
                    }
                }
            }
            let mut status = format!("Repaired {count} books");
            if !errors.is_empty() {
                status += &format!(". {}", errors.join(" · "));
            }
            Ok(Update::Catalogue(crate::Library::open(&root)?, status))
        })
    }
}
pub(super) fn view(s: &State, t: Theme) -> El {
    let pane = &s.tools.repair;
    let ready = !s.busy;
    if let Some(settings) = &pane.settings {
        let status = if settings.configured {
            "A key is saved. Enter a new one to replace it."
        } else {
            "The key is optional. Google Books can also be queried without one."
        };
        return col()
            .gap(8.)
            .child(section("Repair settings", t))
            .child(muted(status, t))
            .child(super::input(
                "Google Books API key",
                &settings.key,
                |s| &mut s.tools.repair.settings.as_mut().unwrap().key,
                t,
            ))
            .child(
                row()
                    .gap(6.)
                    .child(button(
                        "repair-key-save",
                        "Save key",
                        t,
                        ready && !settings.key.text.trim().is_empty(),
                        |s, _| s.save_repair_key(false),
                    ))
                    .child(button(
                        "repair-key-clear",
                        "Clear saved key",
                        t,
                        ready && settings.configured,
                        |s, _| s.save_repair_key(true),
                    ))
                    .child(button("repair-key-cancel", "Cancel", t, ready, |s, _| {
                        s.tools.repair.settings = None
                    })),
            );
    }
    let mut panel = col()
        .key("repair-scroll")
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .gap(8.)
        .child(section("Repair ebook metadata", t));
    if pane.previews.is_empty() {
        let scope = if pane.matched {
            format!(
                "Checking all {} matching books in this library.",
                s.matches.len()
            )
        } else {
            s.book()
                .map(|book| format!("Selected book: {}", book.title))
                .unwrap_or_else(|| "Select a book in the library.".into())
        };
        let help = if pane.mode == Mode::Merge {
            "Merge verifies bibliographic fields and keeps personal notes, ratings, tags and unrelated identifiers."
        } else {
            "Wipe clears personal notes, ratings, tags and unrelated identifiers on verified books. A complete lookup can also clear unconfirmed bibliographic fields."
        };
        let selection = row()
            .gap(6.)
            .child(button(
                "repair-selected",
                "Selected book",
                t,
                ready && pane.matched,
                |s, _| s.tools.repair.matched = false,
            ))
            .child(button(
                "repair-matches",
                "Matching books",
                t,
                ready && !pane.matched,
                |s, _| s.tools.repair.matched = true,
            ));
        let mode = row()
            .gap(6.)
            .child(button(
                "repair-merge",
                "Merge",
                t,
                ready && pane.mode != Mode::Merge,
                |s, _| s.tools.repair.mode = Mode::Merge,
            ))
            .child(button(
                "repair-wipe",
                "Wipe and rebuild",
                t,
                ready && pane.mode != Mode::Wipe,
                |s, _| s.tools.repair.mode = Mode::Wipe,
            ));
        panel = panel
            .child(muted(scope, t))
            .child(selection)
            .child(mode)
            .child(muted(help, t))
            .child(button(
                "repair-preview",
                "Preview repairs",
                t,
                ready,
                |s, _| s.preview_repair(),
            ));
        panel = panel.child(button(
            "repair-settings",
            "Repair settings…",
            t,
            ready,
            |s, _| s.open_repair_settings(),
        ));
        if pane.cancel.is_some() {
            panel = panel.child(button("repair-stop", "Cancel lookup", t, true, |s, _| {
                if let Some(token) = &s.tools.repair.cancel {
                    token.store(true, Ordering::Relaxed);
                }
                s.message = "Cancelling lookup…".into();
            }));
        }
    } else {
        let p = &pane.previews[pane.page];
        let count = pane.previews.iter().filter(|p| p.actionable()).count();
        panel = panel.child(section(
            &format!("{} of {} · {}", pane.page + 1, pane.previews.len(), p.title),
            t,
        ));
        panel = panel
            .child(
                row()
                    .gap(6.)
                    .child(button(
                        "repair-previous",
                        "Previous book",
                        t,
                        ready && pane.page > 0,
                        |s, _| s.repair_page(s.tools.repair.page - 1),
                    ))
                    .child(button(
                        "repair-next",
                        "Next book",
                        t,
                        ready && pane.page + 1 < pane.previews.len(),
                        |s, _| s.repair_page(s.tools.repair.page + 1),
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .child(button(
                        "repair-apply",
                        &format!("Apply {count} reviewed repairs"),
                        t,
                        ready && count > 0,
                        |s, _| s.commit_repair(),
                    ))
                    .child(button(
                        "repair-discard",
                        "Discard preview",
                        t,
                        ready,
                        |s, _| s.tools.repair.reset(),
                    )),
            );
        if let Some(reason) = &p.skipped {
            panel = panel.child(muted(format!("Skipped: {reason}"), t));
        } else if !p.actionable() {
            panel = panel.child(muted("Up to date", t));
        }
        for description in p.descriptions() {
            panel = panel.child(muted(description, t));
        }
        if let Some((old, new)) = &pane.artwork {
            let picture = |i: &Image| el().w(110.).h(128.).pixels_fit(i.pixels(), SurfaceFit::Fit);
            let library = old
                .as_ref()
                .map(picture)
                .unwrap_or_else(|| muted("No cover", t));
            panel = panel.child(
                row()
                    .gap(12.)
                    .child(
                        col()
                            .gap(4.)
                            .child(section("Library cover", t))
                            .child(library),
                    )
                    .child(
                        col()
                            .gap(4.)
                            .child(section("Proposed cover", t))
                            .child(picture(new)),
                    ),
            );
        }
        for note in &p.notes {
            panel = panel.child(muted(note, t));
        }
    }
    panel.child(button(
        "repair-close",
        "Back to library tools",
        t,
        ready,
        |s, _| {
            s.tools.repair.reset();
            s.tools.tab = Tab::Library;
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, ui};
    use calibre_repair::{Edition, Sources};
    use rune::{Env, Runtime};
    use std::{
        fs,
        io::Cursor,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    struct Recorded(Vec<u8>);
    impl Sources for Recorded {
        fn lookup(&mut self, store: &str, _: &str, _: bool) -> Result<Vec<Edition>, String> {
            if store != "Barnes & Noble" {
                return Ok(vec![]);
            }
            Ok(vec![Edition {
                source: store.into(),
                title: "The Harbor".into(),
                authors: vec!["Ada North".into()],
                publisher: "Harbor Press".into(),
                covers: vec!["cover".into()],
                ..Default::default()
            }])
        }
        fn download(&mut self, _: &str, _: usize) -> Result<Vec<u8>, String> {
            Ok(self.0.clone())
        }
    }
    fn previews(root: &Path, source: &mut Recorded) -> Vec<Preview> {
        calibre_repair::preview_with(
            root,
            &[1, 999],
            Mode::Merge,
            &AtomicBool::new(false),
            source,
        )
        .unwrap()
    }
    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.frame(0.);
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing rendered control {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1. / 60.);
    }
    #[test]
    fn review_discard_page_and_apply_from_rune() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("Library");
        calibre_catalogue::create(&root).unwrap();
        let path = work.path().join("text.txt");
        fs::write(&path, b"original text").unwrap();
        calibre_catalogue::add(
            &root,
            &path,
            &calibre_catalogue::Import {
                title: "The Harbor".into(),
                authors: vec!["Ada North".into()],
                fields: [("identifiers".into(), "isbn:9781736110591".into())].into(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut state = State {
            images: Some(rune::ImageCache::new(Arc::new(|| {}))),
            ..Default::default()
        };
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "all-tools");
        click(&mut rt, "edition-repair");
        click(&mut rt, "repair-wipe");
        assert_eq!(rt.state.tools.repair.mode, Mode::Wipe);
        click(&mut rt, "repair-merge");
        let image = image::RgbImage::from_fn(300, 450, |x, y| {
            image::Rgb([x as u8, y as u8, (x + y) as u8])
        });
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let mut source = Recorded(bytes.into_inner());
        let load = |state: &mut State, source: &mut Recorded| {
            state.tools.repair.cancel = Some(Arc::new(AtomicBool::new(false)));
            state.received_repair(state.root().unwrap(), Ok(previews(&root, source)));
        };
        load(&mut rt.state, &mut source);
        rt.invalidate();
        assert!(rt.state.tools.repair.artwork.is_some());
        let img = &rt.state.tools.repair.artwork.as_ref().unwrap().1;
        let until = Instant::now() + Duration::from_secs(15);
        while !img.is_ready() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(img.is_ready() && !img.is_not_found());
        click(&mut rt, "repair-next");
        assert!(rt.state.tools.repair.previews[1].skipped.is_some());
        click(&mut rt, "repair-previous");
        click(&mut rt, "repair-discard");
        assert!(rt.state.tools.repair.previews.is_empty());
        assert_ne!(
            calibre_catalogue::metadata(&root, 1).unwrap()["publisher"],
            "Harbor Press"
        );
        load(&mut rt.state, &mut source);
        rt.invalidate();
        click(&mut rt, "repair-apply");
        let until = Instant::now() + Duration::from_secs(15);
        let result = loop {
            if let Some(job) = rt.state.job.take() {
                break job;
            }
            assert!(Instant::now() < until, "Timed out applying review");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(matches!(result, Ok(Update::Catalogue(_, _))));
        assert_eq!(
            calibre_catalogue::metadata(&root, 1).unwrap()["publisher"],
            "Harbor Press"
        );
        assert!(
            Library::open(&root).unwrap().books[0]
                .cover(&root)
                .is_some()
        );
    }
    #[test]
    fn repair_settings_add_replace_cancel_and_clear() {
        const CHILD: &str = "CALIBRE_TEST_ISOLATED_REPAIR_PREFS";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tools::repair_ui::tests::repair_settings_add_replace_cancel_and_clear",
                ])
                .env(CHILD, "yes")
                .env("CALIBRE_CONFIG_DIRECTORY", temp.path())
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stdout)
            );
            return;
        }
        let config = PathBuf::from(std::env::var_os("CALIBRE_CONFIG_DIRECTORY").unwrap());
        let root = config.join("Empty library");
        calibre_catalogue::create(&root).unwrap();
        let mut state = State::default();
        state.set_library(Library::open(&root).unwrap());
        let mut rt = Runtime::new(
            state,
            ui::view,
            (1100., 780.),
            Env {
                system_dark: false,
                scale: 1.,
            },
        );
        click(&mut rt, "all-tools");
        click(&mut rt, "edition-repair");
        let prefs = config.join("plugins/ebook_metadata_repair.json");
        let value = || {
            serde_json::from_slice::<serde_json::Value>(&fs::read(&prefs).unwrap()).unwrap()["google_key"].as_str().unwrap().to_owned()
        };
        let enter = |rt: &mut Runtime<State>, text: &str| {
            click(rt, "repair-settings");
            let settings = rt.state.tools.repair.settings.as_mut().unwrap();
            assert!(settings.key.is_secure() && settings.key.is_masked());
            assert!(settings.key.text.is_empty());
            settings.key.text.push_str(text);
            rt.invalidate();
        };
        enter(&mut rt, "example-1");
        click(&mut rt, "repair-key-save");
        assert_eq!(value(), "example-1");
        enter(&mut rt, "canceled-draft");
        click(&mut rt, "repair-key-cancel");
        assert_eq!(value(), "example-1");
        enter(&mut rt, "example-2");
        click(&mut rt, "repair-key-save");
        assert_eq!(value(), "example-2");
        enter(&mut rt, "");
        click(&mut rt, "repair-key-clear");
        assert_eq!(value(), "");
        assert!(!calibre_providers::repair::google_key_configured().unwrap());
    }
}
