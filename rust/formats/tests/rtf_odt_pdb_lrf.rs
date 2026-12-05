use calibre_formats::{convert, edit_metadata, read_metadata};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, fs, path::PathBuf};

#[test]
#[ignore = "invoked by rust/formats/tests/rtf_odt_pdb_lrf.py"]
fn rtf_odt_pdb_lrf_fixture() {
    let mode = env::var("CALIBRE_FORMAT_CASE").unwrap();
    let path = PathBuf::from(env::var_os("CALIBRE_FORMAT_INPUT").unwrap());
    if mode == "lrf-scrambled" {
        let out = PathBuf::from(env::var_os("CALIBRE_FORMAT_OUTPUT").unwrap());
        convert(&path, &out).unwrap();
        return;
    }
    let raw: Value = serde_json::from_str(&env::var("CALIBRE_FORMAT_FIELDS").unwrap()).unwrap();
    let fields: BTreeMap<String, String> = raw
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();
    edit_metadata(&path, &fields, None).unwrap();
    let read = read_metadata(&path).unwrap();
    let out = PathBuf::from(env::var_os("CALIBRE_FORMAT_NATIVE_JSON").unwrap());
    fs::write(
        out,
        serde_json::to_vec(&json!({
            "title": read.title,
            "authors": read.authors,
            "publisher": read.publisher,
            "tags": read.tags,
            "comments": read.comments,
            "languages": read.languages,
            "series": read.series,
            "series_index": read.series_index,
            "pubdate": read.pubdate,
            "identifiers": read.identifiers,
            "rating": read.rating,
            "title_sort": read.title_sort,
            "author_sort": read.author_sort,
        }))
        .unwrap(),
    )
    .unwrap();
}
