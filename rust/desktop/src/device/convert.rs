use super::*;
use crate::{Result, library::Library};
use calibre_devices::conversion::Offer;

type SendJob = Box<dyn FnOnce() -> Result<Update> + Send>;
pub(crate) struct AfterConversion {
    generation: Option<u64>,
    send: SendJob,
}
pub(super) struct Prompt {
    root: PathBuf,
    id: i64,
    title: String,
    offer: Offer,
    after: AfterConversion,
}

impl State {
    pub(super) fn device_send(
        &mut self,
        formats: std::io::Result<Vec<String>>,
        wireless: bool,
        label: &'static str,
        send: impl FnOnce() -> Result<Update> + Send + 'static,
    ) {
        let (Some(root), Some(book)) = (self.root(), self.book()) else {
            return;
        };
        let plan = formats.and_then(|fs| Offer::for_book(&root, book, &fs));
        match plan {
            Ok(None) => self.run(label, send),
            Err(e) => self.message = e.to_string(),
            Ok(Some(offer)) => {
                let prompt = Prompt {
                    root,
                    id: book.id,
                    title: book.title.clone(),
                    offer,
                    after: AfterConversion {
                        generation: wireless.then_some(self.devices.generation),
                        send: Box::new(send),
                    },
                };
                if self.devices.auto_convert {
                    self.convert_then_send(prompt)
                } else {
                    self.devices.conversion = Some(prompt)
                }
            }
        }
    }
    fn convert_then_send(&mut self, prompt: Prompt) {
        if self.root().as_ref() != Some(&prompt.root)
            || self.selected != Some(prompt.id)
            || !self.current_reader(&prompt.after)
        {
            self.message = "The selected book or reader changed. Select Send again.".into();
            return;
        }
        self.run("Converting book for the reader…", move || {
            prompt
                .offer
                .attach(&prompt.root, prompt.id)
                .map_err(|e| e.to_string())?;
            Ok(Update::DeviceConverted(
                Library::open(&prompt.root)?,
                prompt.after,
            ))
        });
    }
    fn current_reader(&self, job: &AfterConversion) -> bool {
        job.generation
            .is_none_or(|g| self.devices.generation == g && self.devices.reader.is_some())
    }
    pub(crate) fn device_converted(&mut self, library: Library, job: AfterConversion) {
        if self.root().as_ref() != Some(&library.root) {
            self.message = "Converted book saved to its library.".into();
            return;
        }
        self.set_library(library);
        if self.current_reader(&job) {
            self.run("Sending converted book…", job.send)
        } else {
            self.message="Converted book saved to the library. The wireless reader disconnected before it could be sent.".into()
        }
    }
}

pub(super) fn view(prompt: &Prompt, p: Palette) -> El {
    let source = prompt.offer.input.to_uppercase();
    let output = prompt.offer.output.to_uppercase();
    let title = &prompt.title;
    let question = format!(
        "Convert “{title}” from {source} to {output}, save the new format in your library, and send it to the reader?"
    );
    col().w_full().grow(1.).center().child(
        elevated_card(p)
            .w(520.)
            .padding(24.)
            .gap(12.)
            .child(heading("Convert before sending?", 20., p))
            .child(muted(question, p))
            .child(
                row()
                    .gap(8.)
                    .pt(4.)
                    .flex_wrap()
                    .child(filled_button(
                        "device-convert-once",
                        "Convert and send",
                        p,
                        true,
                        |s, _| {
                            if let Some(pr) = s.devices.conversion.take() {
                                s.convert_then_send(pr)
                            }
                        },
                    ))
                    .child(tonal_button(
                        "device-convert-always",
                        "Always convert and send",
                        p,
                        true,
                        |s, _| {
                            if let Err(e) = calibre_devices::conversion::set_auto_confirm(true) {
                                s.message = e.to_string();
                                return;
                            }
                            s.devices.auto_convert = true;
                            if let Some(pr) = s.devices.conversion.take() {
                                s.convert_then_send(pr)
                            }
                        },
                    ))
                    .child(button(
                        "device-convert-cancel",
                        "Cancel",
                        p,
                        true,
                        |s, _| {
                            s.devices.conversion = None;
                        },
                    )),
            ),
    )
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
        calibre_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("Orchard.txt");
        let contents = b"The orchard keeps its leaves.";
        fs::write(&src, contents).unwrap();
        let (id, _) = calibre_catalogue::import_file(&lib, &src).unwrap();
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
        let offer = s
            .devices
            .conversion
            .take()
            .expect("Send should offer conversion");
        assert_eq!(
            (offer.offer.input.as_str(), offer.offer.output.as_str()),
            ("txt", "epub")
        );
        drop(offer); // The same action as the Cancel button.
        assert!(fs::read_dir(&volume).unwrap().next().is_none());
        assert_eq!(Library::open(&lib).unwrap().books[0].formats.len(), 1);
        s.send_folder();
        let prompt = s.devices.conversion.take().unwrap();
        s.convert_then_send(prompt);
        let Update::DeviceConverted(library, after) = result(&mut s) else {
            panic!("Conversion result missing")
        };
        s.device_converted(library, after);
        let Update::Folder(_, books, _, _) = result(&mut s) else {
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
    }

    #[test]
    #[ignore = "requires python3 and a private CALIBRE_CONFIG_DIRECTORY for the independent wireless peer"]
    fn wireless_send_can_decline_then_convert_and_deliver() {
        let config = std::env::var_os("CALIBRE_CONFIG_DIRECTORY")
            .expect("Set an isolated test configuration");
        assert!(Path::new(&config).is_dir());
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("Library");
        calibre_catalogue::create(&lib).unwrap();
        let src = tmp.path().join("Orchard.html");
        let original = b"<html><body><p>MARKERWIRELESS</p></body></html>";
        fs::write(&src, original).unwrap();
        let (id, _) = calibre_catalogue::import_file(&lib, &src).unwrap();
        let mut s = State::default();
        s.set_library(Library::open(&lib).unwrap());
        s.select(Some(id));
        s.devices.bind = TextEdit::new("127.0.0.1");
        s.devices.port = TextEdit::new("0");
        s.devices.password = TextEdit::new("conversion-test");
        s.start_wireless().unwrap();
        let port = s.devices.wireless.as_ref().unwrap().port;
        let output = tmp.path().join("received.epub");
        let peer =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../devices/tests/convert_before_send.py");
        let mut reader = std::process::Command::new("python3")
            .arg(peer)
            .arg("--wireless-peer")
            .arg(port.to_string())
            .arg(&output)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && s.devices.reader.is_none() {
            s.poll_devices();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(s.devices.reader.is_some());
        s.send_wireless(false);
        assert!(s.devices.conversion.take().is_some());
        assert!(!output.exists());
        assert_eq!(s.book().unwrap().formats.len(), 1);
        s.send_wireless(false);
        let prompt = s.devices.conversion.take().unwrap();
        assert_eq!(prompt.offer.output, "epub");
        s.convert_then_send(prompt);
        let Update::DeviceConverted(library, after) = result(&mut s) else {
            panic!("Missing converted library")
        };
        s.device_converted(library, after);
        assert!(matches!(result(&mut s), Update::Notice(_)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !output.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(output.is_file());
        s.devices
            .wireless
            .as_ref()
            .unwrap()
            .connection
            .eject()
            .unwrap();
        assert!(reader.wait().unwrap().success());
        let book = s.book().unwrap();
        assert_eq!(book.formats.len(), 2);
        let original_format = book.formats.iter().find(|f| f.name == "HTML").unwrap();
        assert_eq!(
            fs::read(book.file(&lib, original_format).unwrap()).unwrap(),
            original
        );
    }
}
