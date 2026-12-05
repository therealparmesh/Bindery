//! Test-only adapter for stock comparisons of the same native API used by the Rune editor.
use calibre_formats::{MetadataTarget, edit_library_metadata, read_metadata};
use std::{collections::BTreeMap, fs, path::PathBuf};
#[test]
#[ignore = "supplied by tests/embedded_publication.py"]
fn gui_metadata_fixture() {
    let root = PathBuf::from(std::env::var_os("CALIBRE_PUBLICATION_FIXTURE").unwrap());
    let options: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("case.json")).unwrap()).unwrap();
    let book = root.join(options["filename"].as_str().unwrap());
    if options["edit"] == true {
        let fields: BTreeMap<String, String> =
            serde_json::from_value(options["fields"].clone()).unwrap();
        let picture = (options["cover"] == true).then(|| fs::read(root.join("new.png")).unwrap());
        edit_library_metadata(
            &book,
            fields,
            picture.as_deref().map(Some),
            MetadataTarget::Library,
        )
        .unwrap();
    }
    let m = read_metadata(&book).unwrap();
    if let Some(img) = m.cover {
        fs::write(root.join("native-cover"), img).unwrap()
    }
    fs::write(root.join("native.json"), serde_json::to_vec(&serde_json::json!({"title":m.title,"authors":m.authors,"comments":m.comments,"publisher":m.publisher,"series":m.series,"series_index":m.series_index,"pubdate":m.pubdate,"tags":m.tags,"identifiers":m.identifiers,"languages":m.languages,"title_sort":m.title_sort,"author_sort":m.author_sort,"rating":m.rating})).unwrap()).unwrap();
}
