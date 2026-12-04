//! JSON-lines front door for replay against the original plugin's simulated firmware.
use calibre_devices::xteink::{Reader, Session};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, BufRead},
    path::PathBuf,
};
fn main() {
    let mut args = env::args().skip(1);
    let endpoint = args.next().unwrap();
    let root = PathBuf::from(args.next().unwrap());
    let mut session = None::<Session>;
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let result = (|| -> io::Result<Value> {
            let v: Value = serde_json::from_str(&line)?;
            let field = |k: &str| v[k].as_str().unwrap_or_default();
            if field("op") == "connect" {
                session = Some(Session::open(&endpoint)?);
                return Ok(json!(session.as_ref().unwrap().reader.identity));
            }
            let s = session
                .as_ref()
                .ok_or_else(|| io::Error::other("No reader"))?;
            let reader: &Reader = &s.reader;
            let dir = field("directory");
            let name = field("name");
            match field("op") {
                "check" => {
                    reader.check(3)?;
                    Ok(json!(true))
                }
                "files" => Ok(json!(
                    reader
                        .files(dir)?
                        .into_iter()
                        .map(|e| (e.name, e.folder, e.size))
                        .collect::<Vec<_>>()
                )),
                "upload" => Ok(json!(reader.upload(
                    dir,
                    name,
                    &root.join("source.epub")
                )?)),
                "download" => {
                    let file = root.join("received.epub");
                    s.download("/Shelf/Café #1 & 2.epub", &file)?;
                    Ok(json!(
                        Sha256::digest(std::fs::read(file)?)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>()
                    ))
                }
                "remove" => {
                    let e = reader
                        .lookup(dir, name)?
                        .ok_or_else(|| io::Error::other("Missing entry"))?;
                    s.remove(dir, &e)?;
                    Ok(json!(true))
                }
                "books" => Ok(json!(s.books()?)),
                "send" => {
                    let b = calibre_devices::TransferBook::from_library(
                        &root.join("library"),
                        v["id"].as_i64().unwrap(),
                        &["epub".into()],
                    )?;
                    Ok(json!(s.send(dir, &b)?))
                }
                _ => Err(io::Error::other("Unknown operation")),
            }
        })();
        println!(
            "{}",
            match result {
                Ok(v) => json!({"value":v}),
                Err(e) => json!({"error":e.to_string()}),
            }
        );
    }
}
