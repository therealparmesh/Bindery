//! Calibre's app presets change driver defaults, leaving per-device overrides intact.
use crate::folder;
use serde_json::{Value, json};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Android,
    Mtp,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadingApp {
    Kindle,
    GenericEpub,
}

pub fn current(transport: Transport) -> ReadingApp {
    let name = match transport {
        Transport::Android => "device_drivers_ANDROID.py.json",
        Transport::Mtp => "mtp_devices.json",
    };
    let is_kindle = folder::config_file(name)
        .ok()
        .and_then(|v| v["format_map"][0].as_str().map(str::to_owned))
        .is_some_and(|fmt| fmt.eq_ignore_ascii_case("azw3"));
    if is_kindle {
        ReadingApp::Kindle
    } else {
        ReadingApp::GenericEpub
    }
}

pub fn apply(transport: Transport, app: ReadingApp) -> io::Result<()> {
    let name = match transport {
        Transport::Android => "device_drivers_ANDROID.py.json",
        Transport::Mtp => "mtp_devices.json",
    };
    folder::edit_config_json(name, |fields| apply_fields(fields, transport, app))
}

fn apply_fields(
    fields: &mut serde_json::Map<String, Value>,
    transport: Transport,
    app: ReadingApp,
) -> io::Result<()> {
    let kindle_formats = json!(["azw3", "mobi", "azw", "azw1", "azw4", "pdf"]);
    match transport {
        Transport::Android => {
            // The USB driver serializes its defaults explicitly, unlike MTP.
            let android = crate::DRIVERS
                .iter()
                .filter_map(|d| d.profile.as_ref())
                .find(|p| p.config == "ANDROID")
                .ok_or_else(|| io::Error::other("Android driver unavailable"))?;
            fields.entry("read_metadata").or_insert(Value::Bool(true));
            fields
                .entry("use_author_sort")
                .or_insert(Value::Bool(false));
            fields
                .entry("save_template")
                .or_insert_with(|| json!(android.template));
            let (formats, subdirs, paths) = match app {
                ReadingApp::Kindle => (
                    kindle_formats,
                    false,
                    format!("kindle,{}", android.main.join(",")),
                ),
                ReadingApp::GenericEpub => (
                    json!(android.formats),
                    android.subdirs,
                    android.main.join(", "),
                ),
            };
            fields.insert("format_map".into(), formats);
            fields.insert("use_subdirs".into(), Value::Bool(subdirs));
            fields.insert("extra_customization".into(), json!([paths, ""]));
        }
        Transport::Mtp => match app {
            ReadingApp::GenericEpub => {
                for key in ["format_map", "send_template", "send_to"] {
                    fields.remove(key);
                }
            }
            ReadingApp::Kindle => {
                fields.insert("format_map".into(), kindle_formats);
                let mut paths: Vec<String> = match fields.get("send_to").filter(|v| !v.is_null()) {
                    Some(list) => serde_json::from_value(list.clone()).map_err(io::Error::other)?,
                    None => crate::mtp::DEFAULT_PATHS
                        .iter()
                        .map(|s| s.to_string())
                        .collect(),
                };
                for path in ["kindle", "Android/data/com.amazon.kindle/files"] {
                    paths.retain(|s| s != path);
                    paths.insert(0, path.to_owned());
                }
                fields.insert("send_to".into(), json!(paths));
                fields.insert("send_template".into(), json!("{title} - {authors}"));
            }
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kindle_mtp_preset_tolerates_explicit_null_send_to() {
        let mut fields = serde_json::Map::from_iter([("send_to".to_owned(), Value::Null)]);
        apply_fields(&mut fields, Transport::Mtp, ReadingApp::Kindle).unwrap();
        let paths = fields["send_to"].as_array().unwrap();
        assert_eq!(paths[0], "Android/data/com.amazon.kindle/files");
        assert_eq!(paths[1], "kindle");
    }
}
