use calibre_protected::{kobo, open_book};
use std::{env, fs, path::PathBuf, process};

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        process::exit(1);
    }
}

fn run() -> calibre_protected::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut key: Option<PathBuf> = None;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--key-file" {
            i += 1;
            key = args.get(i).map(PathBuf::from);
        } else {
            pos.push(args[i].as_str());
        }
        i += 1;
    }
    match pos.as_slice() {
        ["kobo-list", src] => {
            let lib = kobo::Library::open(PathBuf::from(src).as_path())?;
            let rows: Vec<_> = lib
                .books()?
                .into_iter()
                .map(|b| {
                    serde_json::json!({
                        "id": b.id,
                        "title": b.title,
                        "author": b.author,
                        "series": b.series,
                        "protected": b.protected,
                    })
                })
                .collect();
            println!("{}", serde_json::to_string(&rows)?);
        }
        ["kobo-export", src, id, out] => {
            let lib = kobo::Library::open(PathBuf::from(src).as_path())?;
            let tmp = lib.prepare(id, key.as_deref())?;
            fs::copy(&tmp, out)?;
        }
        ["export", src, out] => {
            let key = key.ok_or("Missing --key-file")?;
            let tmp = open_book(PathBuf::from(src).as_path(), &key)?;
            fs::copy(&tmp, out)?;
        }
        _ => return Err("Usage: import_fixture [kobo-list|kobo-export|export] ...".into()),
    }
    Ok(())
}
