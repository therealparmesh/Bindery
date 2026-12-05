//! The Rust side of recorded device contracts (tests/contracts.py).
use calibre_devices::{DRIVERS, EXTENSIONS, TransferBook, drivers};
fn main() {
    // A verification host can compare another target's shipped registry to
    // the original binary running on that platform.
    let inventory = if let Ok(platform) = std::env::var("CALIBRE_CONTRACT_PLATFORM") {
        DRIVERS
            .iter()
            .filter(|d| d.platforms.contains(&platform))
            .cloned()
            .collect()
    } else {
        drivers()
    };
    let sample = TransferBook {
        stored: Default::default(),
        plugboards: serde_json::Value::Null,
        template_fields: Default::default(),
        file: "Original.txt".into(),
        format: "txt".into(),
        metadata: serde_json::json!({"title":"Lumière","authors":["Test Author"],"author_sort":"Author, Test"}),
    };
    match std::env::args().nth(1).as_deref() {
        Some("inventory") => {
            for d in &inventory {
                println!("{}", d.class)
            }
        }
        Some("extensions") => println!("{}", EXTENSIONS.join(" ")),
        Some("main") | Some("carda") | Some("cardb") => {
            let slot = std::env::args().nth(1).unwrap();
            for d in &inventory {
                if let Some(p) = d.profile.as_ref().filter(|p| p.standalone()) {
                    let dirs = match slot.as_str() {
                        "main" => &p.main,
                        "carda" => &p.card_a,
                        _ => &p.card_b,
                    };
                    let folder = dirs.first().map(String::as_str).unwrap_or_default();
                    let path = p.book_name(&sample, &serde_json::Value::Null).unwrap();
                    println!(
                        "{}\t{}",
                        d.class,
                        if folder.is_empty() {
                            path
                        } else {
                            format!("{folder}/{path}")
                        }
                    );
                }
            }
        }
        _ => println!("Device contracts: inventory, extensions, main, carda, cardb"),
    }
}
