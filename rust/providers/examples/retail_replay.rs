//! Compare native listing output with an upstream recording, without contacting any retailer.
use std::io::{self, Read};
fn main() {
    let store = std::env::args().nth(1).expect("store");
    let query = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "Night Harbor".into());
    let mut data = Vec::new();
    io::stdin().read_to_end(&mut data).unwrap();
    let rows = calibre_providers::listing_page(&store, &query, &data, 15).unwrap();
    let rows: Vec<_> = rows
        .into_iter()
        .map(|v| [v.title, v.authors, v.price, v.formats, v.link, v.cover_url])
        .collect();
    println!("{}", serde_json::to_string(&rows).unwrap());
}
