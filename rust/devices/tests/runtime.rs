use calibre_devices::{drivers, folder_books, preferred_format, send_to_folder};
use std::{env, fs, path::PathBuf};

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
    let registry = drivers();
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
    assert!(folder_books(&folder).unwrap().is_empty());
    assert!(send_to_folder(&folder, &library, -1).is_err());
    let sent = send_to_folder(&folder, &library, 1).unwrap();
    let reference: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("folder-reference.json")).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&sent).unwrap(), reference);
    assert_eq!(sent.title, "Lumière");
    assert_eq!(sent.authors, ["Test Author"]);
    assert_eq!(
        fs::read(folder.join(&sent.path)).unwrap(),
        fs::read(root.join("Original.txt")).unwrap()
    );
    assert_eq!(send_to_folder(&folder, &library, 1).unwrap(), sent);
    assert_eq!(folder_books(&folder).unwrap(), [sent]);
}
