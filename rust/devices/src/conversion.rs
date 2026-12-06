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
    // The database stores one bytestring in the short or long protocol-2 encoding.
    let payload = match bytes.strip_prefix(b"\x80\x02") {
        Some([b'U', n, rest @ ..]) => rest.get(..usize::from(*n)),
        Some([b'T', a, b, c, d, rest @ ..]) => {
            rest.get(..u32::from_le_bytes([*a, *b, *c, *d]) as usize)
        }
        _ => None,
    };
    Ok(payload
        .and_then(|b| bindery_catalogue::kepub_preferences::decode_recommendations(b).ok())
        .and_then(|v| {
            v.get("gui_preferred_input_format")?
                .as_str()
                .map(str::to_ascii_lowercase)
        }))
}

impl Offer {
    pub fn for_book(root: &Path, book: &Book, accepted: &[String]) -> io::Result<Option<Self>> {
        if accepted
            .iter()
            .any(|a| book.formats.iter().any(|f| a.eq_ignore_ascii_case(&f.name)))
        {
            return Ok(None);
        }
        let output = accepted
            .iter()
            .map(|f| f.to_ascii_lowercase())
            .find(|f| bindery_formats::OUTPUT_FORMATS.contains(&f.as_str()))
            .ok_or_else(|| {
                io::Error::other(
                    "No book format accepted by this reader and no supported conversion output",
                )
            })?;
        let settings = folder::config_file("global.py.json")?;
        let stored: Vec<String> =
            serde_json::from_value(settings["input_format_order"].clone()).unwrap_or_default();
        let order: Vec<String> = if stored.is_empty() {
            bindery_catalogue::preferences::DEFAULT_INPUT_FORMAT_ORDER
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        } else {
            stored
        };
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
        let tmp = tempfile::tempdir()?;
        let dest = tmp.path().join(format!("converted.{}", self.output));
        conversion::convert(root, id, &self.source, &dest)?;
        bindery_catalogue::attach_format(root, id, &dest, false)
    }
}
pub fn auto_confirm() -> io::Result<bool> {
    Ok(folder::config_file("gui.json")?["questions_to_auto_skip"]
        .as_array()
        .is_some_and(|v| v.iter().any(|key| key == SKIP)))
}
pub fn set_auto_confirm(enabled: bool) -> io::Result<()> {
    let dir =
        folder::config_dir().ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
    let mut settings = folder::config_file("gui.json")?;
    if settings.is_null() {
        settings = serde_json::json!({})
    }
    if settings["questions_to_auto_skip"].is_null() {
        settings["questions_to_auto_skip"] = serde_json::json!([])
    }
    let keys = settings["questions_to_auto_skip"]
        .as_array_mut()
        .ok_or_else(|| io::Error::other("Invalid list of confirmation preferences"))?;
    keys.retain(|key| key != SKIP);
    if enabled {
        keys.push(Value::from(SKIP));
    }
    let desc = "disabled_confirmation_descriptions";
    let key = format!("question:{SKIP}");
    if enabled {
        if !settings[desc].is_object() {
            settings[desc] = serde_json::json!({});
        }
        settings[desc][key] = serde_json::json!({"title":"No suitable formats","message":"Auto convert the following books before uploading to the device?"});
    } else if let Some(map) = settings[desc].as_object_mut() {
        map.remove(&key);
    }
    folder::save_json(&dir.join("gui.json"), &settings)
}
