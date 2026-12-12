//! Identify storage once during detection. A known volume identity overrides
//! the device's default disk order. Leave conflicting evidence for manual choice.
use crate::folder::{self, Profile, Storage};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn identify(p: &Profile, path: &Path) -> Option<Storage> {
    let (primary, legacy) = p.drive_info_names();
    for name in [primary, legacy] {
        let file = path.join(name);
        if file.symlink_metadata().is_ok_and(|m| m.is_file()) {
            let info: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
            return match info["location_code"].as_str()? {
                "main" => Some(Storage::Main),
                "A" | "carda" => Some(Storage::CardA),
                "B" | "cardb" => Some(Storage::CardB),
                _ => None,
            };
        }
    }
    ((p.kobo() && path.join(".kobo/KoboReader.sqlite").is_file())
        || (p.config.starts_with("KINDLE")
            && path.join("system").is_dir()
            && path.join("documents").is_dir())
        || (p.config == "PRS505" && path.join("database/cache/media.xml").is_file()))
    .then_some(Storage::Main)
}

impl Profile {
    /// The calibre mount-order hook for readers with two indistinguishable disks.
    /// None means the driver supplies no ordering rule.
    pub fn swap_storage(&self, os: &str, ids: (u16, u16, u16), options: &Value) -> Option<bool> {
        swap(&self.config, os, ids, options)
    }
}

fn swap(model: &str, os: &str, ids: (u16, u16, u16), options: &Value) -> Option<bool> {
    match model {
        "WAYTEQ" | "HANLINV3" | "HANLINV5" | "SPECTRA" => Some(true),
        "BOOX" => Some(false),
        "TOLINO" => Some(options[0].as_bool().unwrap_or(true)),
        "USER_DEFINED" => Some(options[10].as_bool().unwrap_or(false)),
        "README" if matches!(os, "windows" | "linux") => Some(true),
        "POCKETBOOK701" if os == "windows" => Some(true),
        "ANDROID" if os == "windows" && ids == (0x0e79, 0x1408, 0x0222) => Some(true),
        _ => None,
    }
}

pub(crate) fn detect(
    p: &Profile,
    mounts: &[PathBuf],
    ids: (u16, u16, u16),
) -> Vec<Option<Storage>> {
    use Storage::{CardA, Main};
    let mut slots: Vec<_> = mounts.iter().map(|path| identify(p, path)).collect();
    if let [first, second] = slots.as_mut_slice() {
        match (*first, *second) {
            (Some(Main), None) | (None, Some(CardA)) => {
                *first = Some(Main);
                *second = Some(CardA);
            }
            (None, Some(Main)) | (Some(CardA), None) => {
                *first = Some(CardA);
                *second = Some(Main);
            }
            (Some(a), Some(b)) if a == b => slots.fill(None),
            (None, None) => {
                let Ok(settings) =
                    folder::config_file(&format!("device_drivers_{}.py.json", p.config))
                else {
                    return slots;
                };
                if let Some(reverse) =
                    p.swap_storage(std::env::consts::OS, ids, &settings["extra_customization"])
                {
                    *first = Some(if reverse { CardA } else { Main });
                    *second = Some(if reverse { Main } else { CardA });
                }
            }
            _ => (),
        }
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn firmware_and_platform_drive_order() {
        for model in ["WAYTEQ", "HANLINV3", "HANLINV5", "SPECTRA", "TOLINO"] {
            for os in ["macos", "linux", "windows"] {
                assert_eq!(swap(model, os, (0, 0, 0), &Value::Null), Some(true));
            }
        }
        assert_eq!(
            swap("TOLINO", "linux", (0, 0, 0), &json!([false])),
            Some(false)
        );
        assert_eq!(
            swap(
                "USER_DEFINED",
                "macos",
                (0, 0, 0),
                &json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, true])
            ),
            Some(true)
        );
        assert_eq!(
            swap("ANDROID", "windows", (0x0e79, 0x1408, 0x0222), &Value::Null),
            Some(true)
        );
        assert_eq!(
            swap("ANDROID", "linux", (0x0e79, 0x1408, 0x0222), &Value::Null),
            None
        );
    }
    #[test]
    fn hidden_identity_beats_old_file_and_conflicting_mains_require_a_choice() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let dirs = [a.path().to_owned(), b.path().to_owned()];
        let mut p = Profile::folder();
        p.config = "BOOX".into();
        p.cache = ".metadata.calibre".into();
        std::fs::write(
            a.path().join("driveinfo.calibre"),
            br#"{"location_code":"main"}"#,
        )
        .unwrap();
        std::fs::write(
            a.path().join(".driveinfo.calibre"),
            br#"{"location_code":"A"}"#,
        )
        .unwrap();
        assert_eq!(
            detect(&p, &dirs, (0, 0, 0)),
            [Some(Storage::CardA), Some(Storage::Main)]
        );
        std::fs::write(
            b.path().join(".driveinfo.calibre"),
            br#"{"location_code":"A"}"#,
        )
        .unwrap();
        assert_eq!(detect(&p, &dirs, (0, 0, 0)), [None, None]);
    }
}
