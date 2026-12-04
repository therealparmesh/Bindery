use std::{collections::BTreeMap, env, fs, path::PathBuf, sync::atomic::AtomicBool};

use calibre_repair::{Edition, Sources};
use serde::Deserialize;

#[derive(Deserialize)]
struct Covers {
    directory: PathBuf,
    current: String,
    embedded: String,
    offers: Vec<(String, String)>,
}

fn artwork(c: Covers) -> serde_json::Value {
    struct Images(BTreeMap<String, Vec<u8>>);
    impl Sources for Images {
        fn lookup(&mut self, _: &str, _: &str, _: bool) -> Result<Vec<Edition>, String> {
            unreachable!("the fixture includes the exact editions")
        }
        fn download(&mut self, key: &str, _: usize) -> Result<Vec<u8>, String> {
            self.0
                .get(key)
                .cloned()
                .ok_or_else(|| "image offline".into())
        }
    }
    let read = |name: &str| {
        if name.is_empty() {
            vec![]
        } else {
            fs::read(c.directory.join(name)).unwrap()
        }
    };
    let mut images = Images(BTreeMap::new());
    let records = c
        .offers
        .iter()
        .map(|(source, key)| {
            if key != "offline" {
                images.0.insert(key.clone(), read(key));
            }
            Edition {
                source: source.clone(),
                covers: vec![key.clone()],
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    let winner = calibre_repair::choose_cover(
        read(&c.current),
        read(&c.embedded),
        &records,
        &AtomicBool::new(false),
        &mut vec![],
        &mut images,
    );
    serde_json::json!({"cover":winner.and_then(|data|images.0.into_iter().find(|(_,bytes)|data==*bytes).map(|(key,_)|key))})
}
fn main() {
    let raw = fs::read(env::args_os().nth(1).expect("fixture filename")).unwrap();
    let case: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let answer = if case.get("offers").is_some() {
        artwork(serde_json::from_value(case).unwrap())
    } else {
        calibre_repair::replay(serde_json::from_value(case).unwrap())
    };
    println!("{answer}");
}
