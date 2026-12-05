//! Fixture for `rust/devices/tests/transfer_hardening.py` comparing Calibre 9.20's
//! path shortening directly against `calibre_devices::folder`.

use calibre_devices::folder::{shorten_component, shorten_components_to};
use serde_json::{Value, json};
use std::env;

fn main() {
    let case = env::args().nth(1).expect("case name");
    let out: Value = match case.as_str() {
        "shorten-component-matrix" => {
            let pairs = [
                ("A Very Long Book Title About Maritime Navigation", 10),
                ("Short", 10),
                ("Abcdefghij", 4),
                ("Exact", 5),
                ("Harbour Lantern Chronicle", 15),
            ];
            json!(
                pairs
                    .iter()
                    .map(|&(s, n)| shorten_component(s, n))
                    .collect::<Vec<_>>()
            )
        }
        "shorten-components-to-250" => {
            let author = format!("Author_{}", "A".repeat(140));
            let title = format!("Title_{}.epub", "B".repeat(150));
            let res = shorten_components_to(250, &[author, title], true);
            json!({
                "fits": res.join("/").chars().count() <= 250,
                "ext": res.last().is_some_and(|s| s.ends_with(".epub")),
                "parts": res,
            })
        }
        "shorten-components-to-tight-budget" => {
            let parts = vec![
                "Author Name Long Directory".into(),
                "Series Name Very Long".into(),
                "The Complete Chronicles of the Northern Harbour.azw3".into(),
            ];
            let res = shorten_components_to(60, &parts, true);
            json!({
                "fits": res.join("/").chars().count() <= 60,
                "ext": res.last().is_some_and(|s| s.ends_with(".azw3")),
                "parts": res,
            })
        }
        "shorten-components-kepub-ext" => {
            let parts = vec![
                format!("Long Author Directory Name {}", "X".repeat(90)),
                format!("Long Book Title Name {}.epub", "Y".repeat(120)),
            ];
            let res = shorten_components_to(120, &parts, true);
            json!({
                "fits": res.join("/").chars().count() <= 120,
                "ext": res.last().is_some_and(|s| s.ends_with(".epub")),
                "parts": res,
            })
        }
        other => panic!("unknown case {other}"),
    };
    println!("{}", serde_json::to_string(&out).unwrap());
}
