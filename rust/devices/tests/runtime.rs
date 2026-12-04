use calibre_devices::{drivers, folder_books, preferred_format, send_to_folder};
use std::{env, fs, path::PathBuf, process::Command};

#[test]
fn preference_order_and_case_match() {
    let preferred = vec!["epub".to_owned(), "PDF".to_owned()];
    let available = vec!["pdf".to_owned(), "EPUB".to_owned()];
    assert_eq!(preferred_format(&preferred, &available), Some("epub"));
    assert_eq!(preferred_format(&preferred, &available[..1]), Some("PDF"));
    assert_eq!(preferred_format(&preferred, &[]), None);
}

#[test]
#[ignore = "run python3 rust/devices/tests/verify.py with a calibre runtime"]
fn real_registry_and_folder_device() {
    let root = PathBuf::from(env::var_os("CALIBRE_DEVICE_TEST_ROOT").unwrap());
    let bin = PathBuf::from(env::var_os("CALIBRE_BIN_DIR").unwrap());
    let debugger = || {
        let mut cmd = Command::new(bin.join(format!("calibre-debug{}", env::consts::EXE_SUFFIX)));
        cmd.env(
            "CALIBRE_DEVELOP_FROM",
            env::var_os("CALIBRE_DEVICE_TEST_SOURCE").unwrap(),
        );
        Ok(cmd)
    };
    let registry = drivers(debugger().unwrap()).unwrap();
    let reference: Vec<(String, String, bool)> =
        serde_json::from_slice(&fs::read(root.join("registry.json")).unwrap()).unwrap();
    assert_eq!(
        registry
            .iter()
            .map(|d| (d.class.clone(), d.name.clone(), d.enabled))
            .collect::<Vec<_>>(),
        reference
    );
    assert!(registry.iter().all(|d| d.origin == "BUILTIN"));
    for transport in ["USB mass storage", "MTP", "wireless", "folder"] {
        assert!(registry.iter().any(|d| d.transport == transport));
    }
    let library = root.join("library");
    let folder = root.join("reader");
    assert!(
        folder_books(debugger().unwrap(), &folder)
            .unwrap()
            .is_empty()
    );
    assert!(send_to_folder(debugger, &folder, &library, -1).is_err());
    let sent = send_to_folder(debugger, &folder, &library, 1).unwrap();
    assert_eq!(sent.title, "Lumière");
    assert_eq!(sent.authors, ["Test Author"]);
    assert_eq!(
        fs::read(folder.join(&sent.path)).unwrap(),
        fs::read(root.join("Original.txt")).unwrap()
    );
    assert_eq!(
        send_to_folder(debugger, &folder, &library, 1).unwrap(),
        sent
    );
    assert_eq!(folder_books(debugger().unwrap(), &folder).unwrap(), [sent]);
}
