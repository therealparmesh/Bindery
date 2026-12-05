//! Interactive test harness for tests/native_wireless.py, using only loopback.
use calibre_devices::{
    TransferBook,
    wireless::{Event, LibraryIdentity, Options, Wireless},
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

fn emit(value: Value) {
    println!("{value}");
    io::stdout().flush().unwrap();
}
fn main() -> io::Result<()> {
    let root = std::env::args_os().nth(1).unwrap();
    let root = Path::new(&root);
    let bound = std::env::args_os().nth(3).map(std::path::PathBuf::from);
    let library = if let Some(path) = bound {
        LibraryIdentity {
            name: "Fixture library".into(),
            uuid: calibre_devices::folder::library_uuid(&path)?,
            custom_fields: calibre_catalogue::custom::device_fields(&path, None)
                .map_err(io::Error::other)?,
            root: Some(path),
        }
    } else {
        LibraryIdentity {
            name: "Fixture library".into(),
            uuid: "b5b717e2-ddf4-4049-be28-d1fd69987ee0".into(),
            ..Default::default()
        }
    };
    let service = Wireless::start(
        Options {
            port: 0,
            bind: std::net::Ipv4Addr::LOCALHOST,
            password: std::env::args()
                .nth(2)
                .unwrap_or_else(|| "wire-test".into()),
            library,
        },
        Arc::new(|| {}),
    )?;
    emit(
        json!({"port":service.port,"udp":service.udp_port,"warning":service.advertisement_warning}),
    );
    let c = &service.connection;
    for line in io::stdin().lock().lines() {
        let line = line?;
        let req: Value = serde_json::from_str(&line)?;
        let path = req["path"].as_str().unwrap_or_default();
        let result = (|| -> io::Result<Value> {
            match req["op"].as_str() {
                Some("event") => Ok(
                    match service
                        .events
                        .recv_timeout(Duration::from_secs(10))
                        .map_err(io::Error::other)?
                    {
                        Event::Connected {
                            name,
                            books,
                            formats,
                        } => json!({"connected":name,"books":books,"formats":formats}),
                        Event::Synchronized {
                            changed,
                            marks,
                            future,
                            transfer_error,
                        } => {
                            let mut result =
                                json!({"changed":changed,"marks":marks,"future":future});
                            if let Some(err) = transfer_error {
                                result["transfer_error"] = json!(err);
                            }
                            result
                        }
                        Event::Books(books) => json!({"books":books}),
                        Event::Disconnected(reason) => json!({"disconnected":reason}),
                    },
                ),
                Some("send_library") => {
                    let book = TransferBook::from_wireless_library(
                        &root.join("Fixture Library"),
                        1,
                        &["epub".into()],
                    )?;
                    c.send(book)?;
                    Ok(json!(true))
                }
                Some("send") => {
                    c.send(TransferBook{stored:Default::default(),plugboards:serde_json::Value::Null,template_fields:Default::default(),file:root.join("original.txt"),format:"txt".into(),metadata:req.get("metadata").cloned().unwrap_or_else(||json!({"title":"La lumière","authors":["June Reader"],"author_sort":"Reader, June","uuid":"e844fc05-0534-4bbb-b0a2-da73e448a079","last_modified":"2026-12-01T00:00:00+00:00"}))})?;
                    Ok(json!(true))
                }
                Some("update") => {
                    c.update_metadata(TransferBook{stored:Default::default(),plugboards:serde_json::Value::Null,template_fields:Default::default(),file:root.join("original.txt"),format:"txt".into(),metadata:json!({"title":"Revised title","authors":["Updated Author"],"uuid":req["uuid"],"last_modified":"2026-12-03T00:00:00+00:00"})})?;
                    Ok(json!(true))
                }
                Some("receive") => {
                    c.download(path.to_string(), root.join("received.txt"))?;
                    Ok(json!(true))
                }
                Some("delete") => {
                    c.delete(path.to_string())?;
                    Ok(json!(true))
                }
                Some("refresh") => {
                    c.refresh()?;
                    Ok(json!(true))
                }
                Some("eject") => {
                    c.eject()?;
                    Ok(json!(true))
                }
                _ => Err(io::Error::other("Unknown fixture operation")),
            }
        })();
        emit(result.unwrap_or_else(|e| json!({"error":e.to_string()})));
    }
    Ok(())
}
