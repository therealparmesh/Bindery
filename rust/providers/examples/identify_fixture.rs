use calibre_providers::{BookMetadata, Candidate, IdentifyPreferences, Lookup, identify_editions};
use serde_json::{Value, json};
use std::io;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data: Value = serde_json::from_reader(io::stdin())?;
    let q = &data["query"];
    let lookup = Lookup {
        title: q["title"].as_str().unwrap_or("").into(),
        identifiers: serde_json::from_value(q["identifiers"].clone()).unwrap_or_default(),
        ..Lookup::default()
    };
    let prefs = IdentifyPreferences {
        global: data["global_prefs"].clone(),
        sources: serde_json::from_value(data["source_prefs"].clone())?,
        ui_language: "en".into(),
    };
    let mut candidates = Vec::new();
    for name in ["Google", "Amazon.com", "Edelweiss"] {
        let mut items = Vec::new();
        for raw in data["sources"][name].as_array().into_iter().flatten() {
            let book = BookMetadata {
                values: serde_json::from_value(raw["values"].clone())?,
                identifiers: serde_json::from_value(raw["identifiers"].clone())?,
                ..Default::default()
            };
            items.push(Candidate {
                book,
                cached_cover: raw["cached_cover"] == true,
            });
        }
        candidates.push((name.to_string(), items));
    }
    let editions: Vec<_> = identify_editions(&lookup, candidates, &prefs)
        .into_iter()
        .map(|m| json!({"values":m.values,"identifiers":m.identifiers}))
        .collect();
    println!("{}", serde_json::to_string(&editions)?);
    Ok(())
}
