//! Test adapter for the desktop search and calculated metadata equivalence recording.
use calibre_catalogue::{full_text, library::Library, metadata};
use serde_json::{Value, json};
use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() -> calibre_catalogue::Result<()> {
    let root = PathBuf::from(env::args_os().nth(1).unwrap());
    let queries: Value = serde_json::from_slice(&fs::read(root.join("queries.json"))?)?;
    let lib = Library::open(&root.join("Library"))?;
    let value = if env::args().nth(2).as_deref() == Some("computed") {
        let mut fields = Vec::new();
        for id in [1, 2] {
            let m = metadata(&lib.root, id)?;
            let row = [
                "label",
                "next",
                "raw",
                "many",
                "quantity",
                "day",
                "empty",
                "loop",
                "stored",
                "nested",
                "simple",
                "globaltest",
                "exists",
            ]
            .into_iter()
            .map(|k| {
                let key = format!("#{k}");
                (key.clone(), m[&key].clone())
            })
            .collect::<BTreeMap<_, _>>();
            fields.push(row);
        }
        let mut matches = BTreeMap::new();
        for q in queries[0].as_array().unwrap() {
            let q = q.as_str().unwrap();
            let filter = lib.search_checked(q)?;
            let mut ids: Vec<_> = lib
                .books
                .iter()
                .filter(|b| filter.matches(b))
                .map(|b| b.id)
                .collect();
            ids.sort();
            matches.insert(q, ids);
        }
        json!([fields, matches])
    } else if env::args().nth(2).as_deref() == Some("templates") {
        let m = metadata(&lib.root, 1)?;
        let stored = calibre_catalogue::template::Stored::for_library(&lib.root)?;
        let lookup = |field: &str| Ok(m[field].as_str().unwrap_or("").to_string());
        let ctx = calibre_catalogue::template::Context {
            metadata: &m,
            field: &lookup,
            stored: Some(&stored),
        };
        let mut results = vec![];
        for template in queries[2].as_array().unwrap() {
            results.push(ctx.render(template.as_str().unwrap())?);
        }
        json!(results)
    } else {
        let mut matches = vec![];
        for q in queries[1].as_array().unwrap() {
            matches.push(
                match full_text::search(&lib.root, q[0].as_str().unwrap(), q[1].as_bool().unwrap())
                {
                    Ok(r) => {
                        let mut ids: Vec<_> =
                            r.hits.into_iter().map(|h| (h.book_id, h.format)).collect();
                        ids.sort();
                        json!(ids)
                    }
                    Err(e) if e.to_string().starts_with("Invalid book text search:") => {
                        json!("invalid")
                    }
                    Err(e) => return Err(e),
                },
            );
        }
        json!(matches)
    };
    println!("{}", serde_json::to_string(&value)?);
    Ok(())
}
