//! Select a device conversion only when none of the reader's preferred formats is attached.
use crate::folder;
use bindery_catalogue::{conversion, library::Book};
use rusqlite::{OpenFlags, OptionalExtension};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

const SKIP: &str = "auto_convert_before_send";

pub struct Offer {
    pub input: String,
    pub output: String,
    source: PathBuf,
}

fn decode_pickle_payload(bytes: &[u8]) -> Option<&[u8]> {
    let body = match bytes {
        [0x80, 2 | 3, rest @ ..] => rest,
        [0x80, 4 | 5, 0x95, _, _, _, _, _, _, _, _, rest @ ..] => rest,
        [0x80, 4 | 5, rest @ ..] => rest,
        _ => return None,
    };
    match body {
        [b'U' | b'C' | 0x8c, n, rest @ ..] => rest.get(..usize::from(*n)),
        [b'T' | b'B' | b'X', a, b, c, d, rest @ ..] => {
            rest.get(..u32::from_le_bytes([*a, *b, *c, *d]) as usize)
        }
        [0x8d | 0x8e, a, b, c, d, e, f, g, h, rest @ ..] => {
            let len = usize::try_from(u64::from_le_bytes([*a, *b, *c, *d, *e, *f, *g, *h])).ok()?;
            rest.get(..len)
        }
        _ => None,
    }
}

fn last_input(root: &Path, id: i64) -> io::Result<Option<String>> {
    let db =
        crate::folder::open_sqlite(&root.join("metadata.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(io::Error::other)?;
    let bytes: Option<Vec<u8>> = db
        .query_row(
            "SELECT data FROM conversion_options WHERE book=? AND format='PIPE'",
            [id],
            |row| Ok(row.get_ref(0)?.as_blob().ok().map(<[u8]>::to_vec)),
        )
        .optional()
        .map_err(io::Error::other)?
        .flatten();
    let Some(bytes) = bytes else { return Ok(None) };
    // The database stores one bytestring/string in pickle protocol 2..=5 encoding.
    let payload = decode_pickle_payload(&bytes);
    Ok(payload
        .and_then(|b| bindery_catalogue::conversion_preferences::decode_recommendations(b).ok())
        .and_then(|v| {
            v.get("gui_preferred_input_format")?
                .as_str()
                .map(str::to_ascii_lowercase)
        }))
}

impl Offer {
    pub fn for_book(root: &Path, book: &Book, accepted: &[String]) -> io::Result<Option<Self>> {
        let available: Vec<String> = book.formats.iter().map(|f| f.name.clone()).collect();
        if crate::preferred_format(accepted, &available).is_some() {
            return Ok(None);
        }
        let output = accepted
            .iter()
            .filter_map(|f| bindery_formats::canonical_output_format(f))
            .find(|&f| f != "oeb")
            .map(str::to_owned)
            .ok_or_else(|| {
                io::Error::other(
                    "No book format accepted by this reader and no supported conversion output",
                )
            })?;
        let order = bindery_catalogue::preferences::input_format_order();
        let last = last_input(root, book.id)?;
        let input = book
            .formats
            .iter()
            .filter_map(|f| {
                let lower = f.name.to_ascii_lowercase();
                bindery_formats::INPUT_FORMATS
                    .contains(&lower.as_str())
                    .then_some((lower, f))
            })
            .min_by_key(|(fmt, _)| {
                (
                    last.as_ref() != Some(fmt),
                    order
                        .iter()
                        .position(|p| p.eq_ignore_ascii_case(fmt))
                        .unwrap_or(usize::MAX),
                    fmt.clone(),
                )
            })
            .ok_or_else(|| {
                io::Error::other(
                    "No book format accepted by this reader and no supported conversion input",
                )
            })?;
        Ok(Some(Self {
            source: book.file(root, input.1)?,
            input: input.0,
            output,
        }))
    }

    pub fn attach(self, root: &Path, id: i64) -> bindery_catalogue::Result<()> {
        let src = self.source.display().to_string();
        crate::diag::record(
            "convert",
            "start",
            format_args!(
                "id={id} src={} dst={}",
                crate::diag::quote(&src),
                self.output
            ),
        );
        let tmp = tempfile::tempdir()?;
        let dest = tmp.path().join(format!("converted.{}", self.output));
        let res = (|| -> bindery_catalogue::Result<()> {
            conversion::convert(root, id, &self.source, &dest)?;
            bindery_catalogue::attach_format(root, id, &dest, false)
        })();
        match &res {
            Ok(()) => crate::diag::record(
                "convert",
                "ok",
                format_args!(
                    "id={id} src={} dst={}",
                    crate::diag::quote(&src),
                    self.output
                ),
            ),
            Err(err) => crate::diag::record(
                "convert",
                "err",
                format_args!(
                    "id={id} src={} dst={} err={}",
                    crate::diag::quote(&src),
                    self.output,
                    crate::diag::quote(&err.to_string()),
                ),
            ),
        }
        res
    }
}
pub fn auto_confirm() -> io::Result<bool> {
    Ok(folder::config_file("gui.json")?["questions_to_auto_skip"]
        .as_array()
        .is_some_and(|v| v.iter().any(|key| key == SKIP)))
}
pub fn set_auto_confirm(enabled: bool) -> io::Result<()> {
    let dir = bindery_catalogue::preferences::config_dir()
        .ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    bindery_catalogue::preferences::edit_gui(&dir, |settings| {
        let entry = settings
            .entry("questions_to_auto_skip")
            .or_insert_with(|| serde_json::json!([]));
        if entry.is_null() {
            *entry = serde_json::json!([]);
        }
        let keys = entry
            .as_array_mut()
            .ok_or_else(|| io::Error::other("Invalid list of confirmation preferences"))?;
        keys.retain(|key| key != SKIP);
        if enabled {
            keys.push(Value::from(SKIP));
        }
        let desc = "disabled_confirmation_descriptions";
        let key = format!("question:{SKIP}");
        if enabled {
            if !settings.get(desc).is_some_and(Value::is_object) {
                settings.insert(desc.to_owned(), serde_json::json!({}));
            }
            if let Some(map) = settings.get_mut(desc).and_then(Value::as_object_mut) {
                map.insert(
                    key,
                    serde_json::json!({"title":"No suitable formats","message":"Auto convert the following books before uploading to the device?"}),
                );
            }
        } else if let Some(map) = settings.get_mut(desc).and_then(Value::as_object_mut) {
            map.remove(&key);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn decode_pickle_payload_supports_protocols_2_4_and_5() {
        let inner = b"{\"gui_preferred_input_format\":\"epub\"}";
        let len = inner.len() as u8;

        // Protocol 2 SHORT_BINSTRING ('U')
        let mut p2 = vec![0x80, 0x02, b'U', len];
        p2.extend_from_slice(inner);
        p2.push(b'.');
        assert_eq!(decode_pickle_payload(&p2), Some(inner.as_slice()));

        // Protocol 4 with FRAME (0x95 + 8-byte len) and SHORT_BINUNICODE (0x8c)
        let mut p4 = vec![0x80, 0x04, 0x95];
        p4.extend_from_slice(&((inner.len() + 3) as u64).to_le_bytes());
        p4.push(0x8c);
        p4.push(len);
        p4.extend_from_slice(inner);
        p4.push(b'.');
        assert_eq!(decode_pickle_payload(&p4), Some(inner.as_slice()));

        // Protocol 5 without FRAME and SHORT_BINUNICODE (0x8c)
        let mut p5 = vec![0x80, 0x05, 0x8c, len];
        p5.extend_from_slice(inner);
        p5.push(b'.');
        assert_eq!(decode_pickle_payload(&p5), Some(inner.as_slice()));
    }

    #[test]
    fn set_auto_confirm_uses_gui_lock_and_preserves_other_keys() {
        let child = "BINDERY_AUTO_CONFIRM_LOCK_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion::tests::set_auto_confirm_uses_gui_lock_and_preserves_other_keys",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = bindery_catalogue::preferences::config_dir().unwrap();
        std::fs::write(dir.join("gui.json"), r#"{"other_key": 42}"#).unwrap();
        set_auto_confirm(true).unwrap();
        assert!(!dir.join(".bindery-gui-prefs.lock").exists());
        assert!(auto_confirm().unwrap());
        let raw: Value =
            serde_json::from_slice(&std::fs::read(dir.join("gui.json")).unwrap()).unwrap();
        assert_eq!(raw["other_key"], 42);
        assert!(
            raw["disabled_confirmation_descriptions"]["question:auto_convert_before_send"]
                .is_object()
        );
        set_auto_confirm(false).unwrap();
        assert!(!auto_confirm().unwrap());
    }

    #[test]
    fn offer_for_book_skips_directory_oeb_and_normalizes_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Lib");
        bindery_catalogue::create(&lib).unwrap();
        let txt = dir.path().join("note.txt");
        std::fs::write(&txt, b"Hello device").unwrap();
        bindery_catalogue::import_file(&lib, &txt).unwrap();
        let opened = bindery_catalogue::library::Library::open(&lib).unwrap();
        let book = &opened.books[0];

        // "oeb" (directory format) must be skipped in favor of a single-file output.
        let offer = Offer::for_book(&lib, book, &["oeb".into(), "epub".into()])
            .unwrap()
            .expect("should offer epub conversion");
        assert_eq!(offer.input, "txt");
        assert_eq!(offer.output, "epub");

        // Extension aliases like "typst" normalize to canonical "typ".
        let alias = Offer::for_book(&lib, book, &["oeb".into(), "typst".into()])
            .unwrap()
            .expect("should offer typ conversion");
        assert_eq!(alias.output, "typ");

        // Only "oeb" accepted has no single-file conversion target.
        assert!(Offer::for_book(&lib, book, &["oeb".into()]).is_err());

        // When the book already has the canonical format of an accepted alias
        // (matching lib.rs::preferred_format), no conversion should be offered.
        let typ = dir.path().join("note.typ");
        std::fs::write(&typ, b"= Hello").unwrap();
        bindery_catalogue::attach_format(&lib, book.id, &typ, false).unwrap();
        let reloaded = bindery_catalogue::library::Library::open(&lib).unwrap();
        let with_typ = &reloaded.books[0];
        assert!(
            Offer::for_book(&lib, with_typ, &["typst".into()])
                .unwrap()
                .is_none()
        );
    }
}
