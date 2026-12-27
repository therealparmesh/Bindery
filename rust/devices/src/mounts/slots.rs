//! Identify storage once during detection. A known volume identity overrides
//! the device's default disk order. Leave conflicting evidence for manual choice.
use crate::folder::{self, Profile, Storage};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn identify(p: &Profile, path: &Path) -> Option<Storage> {
    let (primary, legacy) = p.drive_info_names();
    for name in [primary, legacy] {
        let file = path.join(name);
        if file.symlink_metadata().is_ok_and(|m| m.is_file())
            && let Ok(bytes) = std::fs::read(file)
            && let Ok(info) = serde_json::from_slice::<Value>(folder::strip_utf8_bom(&bytes))
            && let Some(slot) = match info["location_code"].as_str() {
                Some("main") => Some(Storage::Main),
                Some("A" | "carda") => Some(Storage::CardA),
                Some("B" | "cardb") => Some(Storage::CardB),
                _ => None,
            }
        {
            return Some(slot);
        }
    }
    ((p.kobo()
        && path
            .join(".kobo")
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir())
        && path
            .join(".kobo/KoboReader.sqlite")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file()))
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

fn mac_main(model: &str, mounts: &[PathBuf], slots: &[Option<Storage>]) -> Option<usize> {
    let prefix = match model {
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" => "Cybook",
        "POCKETBOOK360" => "Pocket",
        "EB511" => "eReader",
        "KOBOTOUCH" => "KOBOeReader",
        _ => return None,
    };
    let mut matches = mounts.iter().enumerate().filter(|(i, path)| {
        slots[*i].is_none()
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(prefix))
    });
    let (i, _) = matches.next()?;
    matches.next().is_none().then_some(i)
}

pub(crate) fn detect(
    p: &Profile,
    mounts: &[PathBuf],
    ids: (u16, u16, u16),
    second_disk_is_higher: Option<bool>,
) -> Vec<Option<Storage>> {
    use Storage::{CardA, Main};
    let mut slots: Vec<_> = mounts.iter().map(|path| identify(p, path)).collect();
    // KoboTouch sorts by the firmware folder even during initial setup,
    // before the database exists. Keep actual database writes tied to the
    // independently verified main volume in kobo_covers::main_volume.
    if p.config == "KOBOTOUCH" && !slots.contains(&Some(Main)) {
        let mut markers = mounts.iter().enumerate().filter(|(i, path)| {
            slots[*i].is_none()
                && path
                    .join(".kobo")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
        });
        if let Some((index, _)) = markers.next()
            && markers.next().is_none()
        {
            slots[index] = Some(Main);
        }
    }
    // A saved drive identity outranks a macOS volume name.
    if cfg!(target_os = "macos")
        && mounts.len() > 1
        && !slots.contains(&Some(Main))
        && let Some(i) = mac_main(&p.config, mounts, &slots)
    {
        slots[i] = Some(Main);
    }
    if slots.len() == 3 {
        let mut free = vec![Main, CardA, Storage::CardB];
        for role in slots.iter().flatten() {
            let Some(i) = free.iter().position(|s| s == role) else {
                return vec![None; 3];
            };
            free.remove(i);
        }
        // Main is identified by firmware or driveinfo. Keep platform order
        // for the two remaining card slots unless one has an explicit label.
        if free.len() == 1 || slots.contains(&Some(Main)) {
            for (slot, role) in slots.iter_mut().filter(|s| s.is_none()).zip(free) {
                *slot = Some(role);
            }
        }
        return slots;
    }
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
                let reverse = match (p.config.as_str(), second_disk_is_higher) {
                    ("HANLINV3" | "HANLINV5" | "SPECTRA", Some(higher)) => Some(higher),
                    _ => {
                        p.swap_storage(std::env::consts::OS, ids, &settings["extra_customization"])
                    }
                };
                if let Some(reverse) = reverse {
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
            detect(&p, &dirs, (0, 0, 0), None),
            [Some(Storage::CardA), Some(Storage::Main)]
        );
        std::fs::write(
            b.path().join(".driveinfo.calibre"),
            br#"{"location_code":"A"}"#,
        )
        .unwrap();
        assert_eq!(detect(&p, &dirs, (0, 0, 0), None), [None, None]);
    }

    #[test]
    fn kobo_firmware_folder_orders_both_directions_before_database_creation() {
        let root = tempfile::tempdir().unwrap();
        let mut p = Profile::folder();
        p.config = "KOBOTOUCH".into();
        let mut dirs = ["Card", "Internal"].map(|s| root.path().join(s));
        std::fs::create_dir_all(&dirs[0]).unwrap();
        std::fs::create_dir_all(dirs[1].join(".kobo")).unwrap();
        let identify = |dirs: &[PathBuf]| detect(&p, dirs, (0, 0, 0), None);
        assert_eq!(identify(&dirs), [Some(Storage::CardA), Some(Storage::Main)]);
        dirs.reverse();
        assert_eq!(identify(&dirs), [Some(Storage::Main), Some(Storage::CardA)]);
        std::fs::create_dir(dirs[1].join(".kobo")).unwrap();
        assert_eq!(identify(&dirs), [None, None]);
        std::fs::write(dirs[1].join(".kobo/KoboReader.sqlite"), []).unwrap();
        assert_eq!(identify(&dirs), [Some(Storage::CardA), Some(Storage::Main)]);
    }

    #[test]
    fn every_saved_three_volume_assignment_preserves_roles_or_rejects_conflicts() {
        use Storage::{CardA, CardB, Main};
        let p = Profile::folder();
        let tmp = tempfile::tempdir().unwrap();
        let dirs = ["disk0", "disk1", "disk2"].map(|s| tmp.path().join(s));
        for dir in &dirs {
            std::fs::create_dir(dir).unwrap();
        }
        let roles = [None, Some(Main), Some(CardA), Some(CardB)];
        for code in 0..64 {
            let input = [0, 2, 4].map(|shift| roles[(code >> shift) & 3]);
            for (dir, role) in dirs.iter().zip(input) {
                let file = dir.join(p.drive_info_names().0);
                let value = match role {
                    Some(Main) => "main",
                    Some(CardA) => "A",
                    Some(CardB) => "B",
                    None => {
                        if file.exists() {
                            std::fs::remove_file(file).unwrap();
                        }
                        continue;
                    }
                };
                std::fs::write(file, json!({"location_code":value}).to_string()).unwrap();
            }
            let slots = detect(&p, &dirs, (0, 0, 0), None);
            if input
                .iter()
                .enumerate()
                .any(|(i, r)| r.is_some() && input[..i].contains(r))
            {
                assert_eq!(slots, [None; 3], "{input:?}");
            } else {
                for (i, r) in input.iter().enumerate().filter(|(_, r)| r.is_some()) {
                    assert_eq!(slots[i], *r, "{input:?}");
                }
                if input.contains(&Some(Main)) || input.iter().flatten().count() == 2 {
                    for role in [Main, CardA, CardB] {
                        assert!(slots.contains(&Some(role)), "{input:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn three_volumes_and_hanlin_disk_numbers() {
        use Storage::{CardA, CardB, Main};
        let dir = tempfile::tempdir().unwrap();
        let paths = ["A", "Main", "B"].map(|name| dir.path().join(name));
        let mut p = Profile::folder();
        p.config = "PRS505".into();
        std::fs::create_dir_all(paths[1].join("database/cache")).unwrap();
        std::fs::write(paths[1].join("database/cache/media.xml"), "<cache/>").unwrap();
        // Valid JSON without location_code must fall through to firmware markers.
        std::fs::write(paths[1].join("driveinfo.calibre"), b"{}").unwrap();
        assert_eq!(
            detect(&p, &paths, (0, 0, 0), None),
            [Some(CardA), Some(Main), Some(CardB)]
        );
        for i in [0, 2] {
            std::fs::create_dir_all(&paths[i]).unwrap();
            std::fs::write(
                paths[i].join("driveinfo.calibre"),
                br#"{"location_code":"B"}"#,
            )
            .unwrap();
        }
        assert_eq!(detect(&p, &paths, (0, 0, 0), None), [None; 3]);
        p.config = "HANLINV5".into();
        let disks = ["one", "two"].map(|name| dir.path().join(name));
        assert_eq!(
            detect(&p, &disks, (0, 0, 0), Some(false)),
            [Some(Main), Some(CardA)]
        );
        assert_eq!(
            detect(&p, &disks, (0, 0, 0), Some(true)),
            [Some(CardA), Some(Main)]
        );
    }

    #[test]
    fn mac_volume_names_respect_saved_card_roles_and_ambiguity() {
        for (model, name) in [
            ("DIVA", "Cybook"),
            ("MUSE", "Cybook"),
            ("ORIZON", "Cybook"),
            ("CYBOOK", "Cybook"),
            ("POCKETBOOK360", "PocketBook"),
            ("KOBOTOUCH", "KOBOeReader"),
            ("EB511", "eReader"),
        ] {
            let paths = [
                PathBuf::from("/Volumes/SD"),
                Path::new("/Volumes").join(name),
            ];
            assert_eq!(mac_main(model, &paths, &[None, None]), Some(1));
            assert_eq!(mac_main(model, &paths, &[None, Some(Storage::CardA)]), None);
            assert_eq!(
                mac_main(model, &[paths[1].clone(), paths[1].clone()], &[None, None]),
                None
            );
        }
    }

    #[test]
    fn identify_strips_utf8_bom_from_driveinfo() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profile::folder();
        std::fs::write(
            dir.path().join("driveinfo.calibre"),
            b"\xEF\xBB\xBF{\"location_code\":\"A\"}",
        )
        .unwrap();
        assert_eq!(identify(&p, dir.path()), Some(Storage::CardA));
    }
}
