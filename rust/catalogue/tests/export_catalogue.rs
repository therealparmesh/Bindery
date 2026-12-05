use calibre_catalogue::catalog::generate;
use std::{fs, path::PathBuf};
#[test]
#[ignore = "run with rust/parity/desktop_catalogue.py to create independent calibre reference files"]
fn compare_catalogue_files() {
    let root = PathBuf::from(std::env::var_os("CATALOGUE_REFERENCE").unwrap());
    let library = root.join("Library");
    for (label, fields) in [
        ("all", "all"),
        (
            "selected",
            "id,title,authors,series,series_index,tags,formats,identifiers,languages,library_name",
        ),
    ] {
        for ext in ["csv", "xml", "bib"] {
            let out = root.join(format!("native-{label}.{ext}"));
            generate(&library, &[2, 1], &out, "My catalogue", fields, "id").unwrap();
            let actual = fs::read_to_string(&out).unwrap();
            let expected = fs::read_to_string(root.join(format!("stock-{label}.{ext}"))).unwrap();
            if ext == "bib" {
                let body = |s: &str| s.split_once("\n\n").map_or(s, |(_, rest)| rest).to_owned();
                assert_eq!(body(&actual), body(&expected));
            } else {
                assert_eq!(actual, expected);
            }
        }
    }
    let one = root.join("one.csv");
    generate(&library, &[2], &one, "", "id,title", "title_sort").unwrap();
    let before = fs::read_to_string(&one).unwrap();
    assert_eq!(before.lines().count(), 2);
    assert!(generate(&library, &[2], &one, "", "wrong_field", "id").is_err());
    assert_eq!(fs::read_to_string(&one).unwrap(), before);
    assert!(
        generate(
            &library,
            &[1],
            &library.join("catalogue.csv"),
            "",
            "all",
            "id"
        )
        .is_err()
    );
    for ext in ["epub", "azw3", "mobi"] {
        let out = root.join(format!("catalogue.{ext}"));
        generate(
            &library,
            &[1, 2],
            &out,
            "My catalogue",
            "id,title,authors,tags",
            "id",
        )
        .unwrap();
        assert!(!fs::read(out).unwrap().is_empty());
    }
}
