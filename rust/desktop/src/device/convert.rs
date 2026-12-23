use super::*;
use crate::{Library, Result};
use bindery_devices::conversion::Offer;

#[derive(Clone, Copy)]
pub(super) enum SendTarget {
    Mounted,
    Mtp,
    Wireless,
    Xteink,
}

type SendJob = Box<dyn FnOnce() -> Result<Update> + Send>;
pub(crate) struct AfterConversion {
    generation: Option<u64>,
    mounted_folder: Option<PathBuf>,
    mtp_generation: Option<u64>,
    xteink: Option<String>,
    persisted_auto_convert: bool,
    send: SendJob,
}
pub(super) struct OfferItem {
    pub(super) id: i64,
    pub(super) title: String,
    pub(super) offer: Offer,
}

pub(crate) struct Prompt {
    root: PathBuf,
    single_selected: Option<i64>,
    has_ready: bool,
    offers: Vec<OfferItem>,
    after: AfterConversion,
}

fn run_conversion(mut prompt: Prompt, persist_always: bool) -> Result<Update> {
    let mut failures = Vec::new();
    let total = prompt.offers.len();
    if total == 1 && !prompt.has_ready {
        if let Some(item) = prompt.offers.into_iter().next() {
            item.offer
                .attach(&prompt.root, item.id)
                .map_err(|e| e.to_string())?;
        }
    } else {
        for item in prompt.offers {
            if let Err(e) = item.offer.attach(&prompt.root, item.id) {
                failures.push(format!(
                    "{}: {e}",
                    crate::book_error_label(item.id, &item.title)
                ));
            }
        }
        if failures.len() == total && !prompt.has_ready {
            return Err(format!(
                "Could not convert any selected book: {}",
                failures.join("; ")
            ));
        }
    }
    let mut warning = if failures.is_empty() {
        None
    } else if failures.len() == total {
        Some(format!(
            "Could not convert {} ({}).",
            crate::theme::plural(total, "book", "books"),
            failures.join("; ")
        ))
    } else {
        Some(format!(
            "Converted {} of {}; {} failed ({}).",
            total - failures.len(),
            crate::theme::plural(total, "book", "books"),
            failures.len(),
            failures.join("; ")
        ))
    };
    if persist_always {
        match bindery_devices::conversion::set_auto_confirm(true) {
            Ok(()) => prompt.after.persisted_auto_convert = true,
            Err(e) => {
                let note = format!("Could not save auto-convert preference: {e}.");
                warning = Some(match warning {
                    Some(prev) => format!("{prev} {note}"),
                    None => note,
                });
            }
        }
    }
    Ok(Update::DeviceConverted(
        Library::open(&prompt.root)?,
        prompt.after,
        warning,
    ))
}

impl State {
    fn after_conversion(&self, target: SendTarget, send: SendJob) -> AfterConversion {
        AfterConversion {
            generation: matches!(target, SendTarget::Wireless).then_some(self.devices.generation),
            mounted_folder: matches!(target, SendTarget::Mounted)
                .then(|| self.devices.folder.clone())
                .flatten(),
            mtp_generation: matches!(target, SendTarget::Mtp)
                .then_some(self.devices.mtp.generation()),
            xteink: matches!(target, SendTarget::Xteink)
                .then(|| self.devices.xteink.connected_label())
                .flatten(),
            persisted_auto_convert: false,
            send,
        }
    }
    pub(super) fn device_send(
        &mut self,
        formats: impl FnOnce() -> std::io::Result<Vec<String>> + Send + 'static,
        target: SendTarget,
        label: &'static str,
        send: impl FnOnce() -> Result<Update> + Send + 'static,
    ) {
        let (Some(root), Some(book)) = (self.root(), self.book().cloned()) else {
            return;
        };
        let auto_convert = self.devices.auto_convert;
        let after = self.after_conversion(target, Box::new(send));
        self.run(label, move || {
            let fs = formats().map_err(|e| e.to_string())?;
            let Some(offer) = Offer::for_book(&root, &book, &fs).map_err(|e| e.to_string())? else {
                return (after.send)();
            };
            let prompt = Prompt {
                root,
                single_selected: Some(book.id),
                has_ready: false,
                offers: vec![OfferItem {
                    id: book.id,
                    title: book.title,
                    offer,
                }],
                after,
            };
            if auto_convert {
                run_conversion(prompt, false)
            } else {
                Ok(Update::DeviceSendPrompt(Box::new(prompt)))
            }
        });
    }
    pub(super) fn device_send_batch(
        &mut self,
        ids: &[i64],
        formats: impl FnOnce() -> std::io::Result<Vec<String>> + Send + 'static,
        target: SendTarget,
        label: &'static str,
        send: impl FnOnce() -> Result<Update> + Send + 'static,
    ) {
        let (Some(root), Some(library)) = (self.root(), self.library.as_ref()) else {
            return;
        };
        let books: Vec<crate::Book> = ids
            .iter()
            .filter_map(|&id| library.books.iter().find(|b| b.id == id).cloned())
            .collect();
        let auto_convert = self.devices.auto_convert;
        let after = self.after_conversion(target, Box::new(send));
        self.run(label, move || {
            let fs = formats().map_err(|e| e.to_string())?;
            let mut offers = Vec::new();
            let mut has_ready = false;
            for book in books {
                match Offer::for_book(&root, &book, &fs) {
                    Ok(Some(offer)) => offers.push(OfferItem {
                        id: book.id,
                        title: book.title,
                        offer,
                    }),
                    Ok(None) => has_ready = true,
                    Err(_) => {}
                }
            }
            if offers.is_empty() {
                return (after.send)();
            }
            let prompt = Prompt {
                root,
                single_selected: None,
                has_ready,
                offers,
                after,
            };
            if auto_convert {
                run_conversion(prompt, false)
            } else {
                Ok(Update::DeviceSendPrompt(Box::new(prompt)))
            }
        });
    }
    fn ensure_prompt_current(&mut self, prompt: &Prompt) -> bool {
        if self.root().as_ref() != Some(&prompt.root)
            || prompt
                .single_selected
                .is_some_and(|id| self.selected != Some(id))
            || !self.current_reader(&prompt.after)
        {
            self.set_error("The selected book or reader changed. Try sending again.");
            return false;
        }
        true
    }
    pub(crate) fn present_conversion_prompt(&mut self, prompt: Prompt) {
        if !self.ensure_prompt_current(&prompt) {
            return;
        }
        self.devices.conversion = Some(prompt);
        self.load_device_settings();
        if !self.devices.visible {
            self.close_tools();
            self.devices.visible = true;
            self.focused_inputs.clear();
            self.set_info("Format conversion is required before sending to this reader.");
        } else {
            self.clear_message();
        }
    }
    pub(super) fn convert_then_send(&mut self, prompt: Prompt, persist_always: bool) {
        if !self.ensure_prompt_current(&prompt) {
            return;
        }
        let label = if prompt.offers.len() == 1 {
            "Converting book for the reader…"
        } else {
            "Converting selected books for the reader…"
        };
        self.run(label, move || run_conversion(prompt, persist_always));
    }
    fn current_reader(&self, job: &AfterConversion) -> bool {
        let wireless_ok = job
            .generation
            .is_none_or(|g| self.devices.generation == g && self.devices.reader.is_some());
        let mounted_ok = job
            .mounted_folder
            .as_ref()
            .is_none_or(|dir| self.devices.folder.as_ref() == Some(dir));
        let mtp_ok = job
            .mtp_generation
            .is_none_or(|g| self.devices.mtp.is_connected() && self.devices.mtp.generation() == g);
        let xteink_ok = job
            .xteink
            .as_ref()
            .is_none_or(|id| self.devices.xteink.connected_label().as_ref() == Some(id));
        wireless_ok && mounted_ok && mtp_ok && xteink_ok
    }
    pub(crate) fn device_converted(
        &mut self,
        library: Library,
        job: AfterConversion,
        warning: Option<String>,
    ) {
        if job.persisted_auto_convert {
            self.prefs_loader.cancel();
            self.devices.auto_convert = true;
            self.tools.prefs.auto_convert = true;
        }
        if self.root().as_ref() != Some(&library.root) {
            if let Some(w) = warning {
                self.set_error(w);
            } else {
                self.set_info("Converted book saved to its library.");
            }
            return;
        }
        let prev_startup = self.devices.startup_library.replace(library.root.clone());
        self.set_library(library);
        if prev_startup.is_none() {
            self.devices.startup_library = None;
        }
        if self.current_reader(&job) {
            let label = warning.as_deref().unwrap_or("Sending converted book…");
            let send: SendJob = if let Some(w) = warning.clone() {
                let inner = job.send;
                Box::new(move || match inner() {
                    Ok(Update::Folder(dir, books, model, msg, _)) => Ok(Update::Folder(
                        dir,
                        books,
                        model,
                        prepend_warning(&w, &msg),
                        crate::theme::StatusLevel::Error,
                    )),
                    Ok(Update::Notice(msg, _)) => Ok(Update::Notice(
                        prepend_warning(&w, &msg),
                        crate::theme::StatusLevel::Error,
                    )),
                    Ok(Update::Xteink(mut resp)) => {
                        resp.prepend_warning(&w);
                        Ok(Update::Xteink(resp))
                    }
                    Ok(Update::Mtp(mut resp)) => {
                        resp.prepend_warning(&w);
                        Ok(Update::Mtp(resp))
                    }
                    Ok(other) => Ok(other),
                    Err(e) => Err(prepend_warning(&w, &e)),
                })
            } else {
                job.send
            };
            self.run(label, send)
        } else {
            self.set_error(warning.unwrap_or_else(|| {
                "Converted book saved to the library. The reader disconnected before it could be sent.".into()
            }));
        }
    }
}

pub(super) fn prepend_warning(warning: &str, message: &str) -> String {
    if message.is_empty() {
        warning.to_owned()
    } else {
        format!("{warning} {message}")
    }
}

pub(super) fn mount_dialog(prompt: &Prompt, busy: bool, p: Palette, overlays: &mut Vec<El>) {
    let kit = crate::theme::kit_ref(p);
    let question = if let [item] = prompt.offers.as_slice() {
        let source = item.offer.input.to_uppercase();
        let output = item.offer.output.to_uppercase();
        let title = &item.title;
        let send = if prompt.single_selected.is_some() {
            "send it to the reader"
        } else {
            "send all selected books to the reader"
        };
        format!(
            "Convert “{title}” from {source} to {output}, save the new format in your library, and {send}?"
        )
    } else {
        format!(
            "Convert {} to formats accepted by this reader, save the new formats in your library, and send all selected books?",
            crate::theme::plural(prompt.offers.len(), "selected book", "selected books")
        )
    };
    rune_kit::Dialog::new("device-convert", "Convert before sending?")
        .open(true)
        .fit()
        .width(520.)
        .description(question)
        .close_disabled(busy)
        .on_close(|s: &mut State| s.devices.conversion = None)
        .footer(
            row()
                .key("device-convert-actions")
                .w_full()
                .gap(8.)
                .flex_wrap()
                .justify_end()
                .child(button(
                    "device-convert-cancel",
                    "Cancel",
                    p,
                    !busy,
                    |s, _| s.devices.conversion = None,
                ))
                .child(tonal_button(
                    "device-convert-always",
                    "Always convert and send",
                    p,
                    !busy,
                    |s, _| {
                        if let Some(pr) = s.devices.conversion.take() {
                            s.convert_then_send(pr, true)
                        }
                    },
                ))
                .child(filled_button(
                    "device-convert-once",
                    "Convert and send",
                    p,
                    !busy,
                    |s, _| {
                        if let Some(pr) = s.devices.conversion.take() {
                            s.convert_then_send(pr, false)
                        }
                    },
                )),
        )
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn result(s: &mut State) -> Update {
        let stop = Instant::now() + Duration::from_secs(30);
        while Instant::now() < stop {
            if let Some(r) = s.job.take() {
                s.busy = false;
                return r.unwrap();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Device job timed out")
    }

    #[test]
    fn mounted_send_can_decline_then_convert_attach_and_send() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        let volume = tmp.path().join("Reader");
        fs::create_dir(&volume).unwrap();
        bindery_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("Orchard.txt");
        let contents = b"The orchard keeps its leaves.";
        fs::write(&src, contents).unwrap();
        let (id, _) = bindery_catalogue::import_file(&lib, &src).unwrap();
        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.select(Some(id));
        let mut profile = folder::Profile::folder();
        profile.config = "RUNE_CONVERSION_TEST".into();
        profile.formats = vec!["ignored".into(), "epub".into(), "pdf".into()];
        s.devices.model = Some(Mounted {
            name: "Test volume".into(),
            profile: Box::new(profile),
            storage: folder::Storage::Main,
        });
        s.devices.folder = Some(volume.clone());
        s.send_folder();
        let Update::DeviceSendPrompt(offer) = result(&mut s) else {
            panic!("Send should offer conversion")
        };
        s.present_conversion_prompt(*offer);
        let offer = s
            .devices
            .conversion
            .take()
            .expect("Send should offer conversion");
        assert_eq!(offer.offers.len(), 1);
        assert_eq!(
            (
                offer.offers[0].offer.input.as_str(),
                offer.offers[0].offer.output.as_str()
            ),
            ("txt", "epub")
        );
        drop(offer); // The same action as the Cancel button.
        assert!(fs::read_dir(&volume).unwrap().next().is_none());
        assert_eq!(Library::open(&lib).unwrap().books[0].formats.len(), 1);
        s.send_folder();
        let Update::DeviceSendPrompt(prompt) = result(&mut s) else {
            panic!("Second send should offer conversion")
        };
        s.present_conversion_prompt(*prompt);
        let prompt = s.devices.conversion.take().unwrap();
        s.convert_then_send(prompt, false);
        let Update::DeviceConverted(library, after, warning) = result(&mut s) else {
            panic!("Conversion result missing")
        };
        assert!(warning.is_none());
        s.device_converted(library, after, warning);
        let Update::Folder(_, books, _, _, _) = result(&mut s) else {
            panic!("Folder transfer missing")
        };
        let attached = s.book().unwrap();
        assert_eq!(attached.formats.len(), 2);
        let original = attached.formats.iter().find(|f| f.name == "TXT").unwrap();
        assert_eq!(
            fs::read(attached.file(&lib, original).unwrap()).unwrap(),
            contents
        );
        assert_eq!(books.len(), 1);
        assert!(books[0].path.ends_with(".epub"));
        assert!(fs::metadata(volume.join(&books[0].path)).unwrap().len() > 0);
        s.send_folder();
        assert!(s.devices.conversion.is_none());
        assert!(matches!(result(&mut s), Update::Folder(..)));

        // Disconnecting the mounted folder before device_converted completes must NOT send.
        let mut disconnected = State::default();
        disconnected.set_library(Library::open(&lib).unwrap());
        disconnected.devices.folder = Some(volume.clone());
        let job = AfterConversion {
            generation: None,
            mounted_folder: Some(volume),
            mtp_generation: None,
            xteink: None,
            persisted_auto_convert: false,
            send: Box::new(|| panic!("send closure must not run after folder disconnect")),
        };
        assert!(disconnected.current_reader(&job));
        disconnected.devices.disconnect_folder();
        assert!(!disconnected.current_reader(&job));
        disconnected.device_converted(Library::open(&lib).unwrap(), job, None);
        assert_eq!(disconnected.message_level, crate::theme::StatusLevel::Error);
    }

    #[test]
    fn partial_conversion_warning_is_prepended_to_send_result_as_error() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        let volume = tmp.path().join("Reader");
        fs::create_dir(&volume).unwrap();
        bindery_catalogue::create(&lib).unwrap();
        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.devices.folder = Some(volume.clone());

        let vol = volume.clone();
        let job = AfterConversion {
            generation: None,
            mounted_folder: Some(volume),
            mtp_generation: None,
            xteink: None,
            persisted_auto_convert: false,
            send: Box::new(move || {
                Ok(Update::Folder(
                    vol,
                    vec![],
                    None,
                    "Sent 1 book to Reader.".into(),
                    crate::theme::StatusLevel::Success,
                ))
            }),
        };
        let warning = "Converted 1 of 2 books; 1 failed (Broken: bad format).".to_owned();
        s.device_converted(Library::open(&lib).unwrap(), job, Some(warning.clone()));
        let Update::Folder(_, _, _, msg, level) = result(&mut s) else {
            panic!("Expected Update::Folder")
        };
        assert_eq!(level, crate::theme::StatusLevel::Error);
        assert!(msg.starts_with(&warning), "missing warning prefix: {msg}");
        assert!(
            msg.contains("Sent 1 book to Reader."),
            "missing send result: {msg}"
        );
    }

    #[test]
    fn batch_conversion_failure_still_sends_already_ready_books() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        let volume = tmp.path().join("Reader");
        fs::create_dir(&volume).unwrap();
        bindery_catalogue::create(&lib).unwrap();

        let good_src = tmp.path().join("ready.epub");
        fs::write(
            &good_src,
            include_bytes!("../../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let good_id = bindery_catalogue::add(
            &lib,
            &good_src,
            &bindery_catalogue::Import {
                title: "Already Ready".into(),
                authors: vec!["Ada".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Add a corrupt .cbz so Offer::for_book plans a conversion to epub that fails during attach.
        let bad_src = tmp.path().join("broken.cbz");
        fs::write(&bad_src, b"not a valid zip archive").unwrap();
        let bad_id = bindery_catalogue::add(
            &lib,
            &bad_src,
            &bindery_catalogue::Import {
                title: "Broken CBZ".into(),
                authors: vec!["Bob".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let library = Library::open(&lib).unwrap();
        let bad_book = library.books.iter().find(|b| b.id == bad_id).unwrap();
        let offer = Offer::for_book(&lib, bad_book, &["epub".to_owned()])
            .unwrap()
            .expect("expected conversion offer for CBZ -> EPUB");
        let vol = volume.clone();
        let prompt = Prompt {
            root: lib,
            single_selected: None,
            has_ready: true,
            offers: vec![OfferItem {
                id: bad_id,
                title: "Broken CBZ".into(),
                offer,
            }],
            after: AfterConversion {
                generation: None,
                mounted_folder: Some(volume),
                mtp_generation: None,
                xteink: None,
                persisted_auto_convert: false,
                send: Box::new(move || {
                    Ok(Update::Folder(
                        vol,
                        vec![],
                        None,
                        format!("Sent book {good_id}"),
                        crate::theme::StatusLevel::Success,
                    ))
                }),
            },
        };

        let update = run_conversion(prompt, false)
            .expect("batch with ready book must still proceed when all conversions fail");
        let Update::DeviceConverted(_, _, warning) = update else {
            panic!("Expected Update::DeviceConverted")
        };
        let warning = warning.expect("expected conversion failure warning");
        assert!(
            warning.contains("Broken CBZ"),
            "warning should identify failing book: {warning}"
        );
    }
}
