use crate::{Result, flag};
use calibre_catalogue::trash::Entry;
use chrono::{DateTime, Local, SecondsFormat, Utc};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn run(
    mut args: Vec<String>,
    call: impl FnOnce(&str, &BTreeSet<i64>, bool) -> Result<Value>,
) -> Result<()> {
    let machine = flag(&mut args, &["--for-machine"]);
    let formats = flag(&mut args, &["--formats"]);
    let action = args.first().map(String::as_str).unwrap_or("list");
    let operands = args.get(1..).unwrap_or_default();
    let mut ids = BTreeSet::new();
    match action {
        "empty" | "list" => {
            if !operands.is_empty() {
                return Err(format!("Error: Too many arguments: {}", operands.join(" ")).into());
            }
            if formats {
                return Err(format!(
                    "Error: The --formats option cannot be used with the {action} action"
                )
                .into());
            }
        }
        "delete" | "restore" => {
            if operands.is_empty() {
                return Err("Error: You must specify the ids of the books".into());
            }
            for s in operands.iter().flat_map(|s| s.split(',')) {
                let number = |s: &str| {
                    s.trim()
                        .parse::<i64>()
                        .map_err(|_| "Error: Book ids must be numbers")
                };
                if let Some((a, b)) = s.split_once('-') {
                    ids.extend(number(a)?..number(b)?);
                } else {
                    ids.insert(number(s)?);
                }
            }
        }
        _ => return Err(format!("Unknown action: {action}").into()),
    }
    let reply = call(action, &ids, formats)?;
    if reply[0] != true {
        return Err(reply[1]
            .as_str()
            .unwrap_or("Invalid trash response")
            .to_owned()
            .into());
    }
    let data = &reply[1];
    if action == "empty" {
        println!("The trash bin has been emptied");
    } else if action == "list" {
        let (books, formats): (Vec<Entry>, Vec<Entry>) = serde_json::from_value(data.clone())?;
        let mut output = json!({});
        for (heading, entries) in [("Books", books), ("Formats", formats)] {
            let mut rows = Vec::new();
            if !machine && !entries.is_empty() {
                println!("{heading}:");
            }
            for Entry(id, title, author, timestamp, formats, restorable) in entries {
                let date = DateTime::<Utc>::from_timestamp_micros((timestamp * 1e6).round() as i64)
                    .ok_or("Invalid trash date")?;
                if machine {
                    let precision = if date.timestamp_subsec_micros() == 0 {
                        SecondsFormat::Secs
                    } else {
                        SecondsFormat::Micros
                    };
                    rows.push(json!({"id":id,"title":title,"author":author,"removed":date.to_rfc3339_opts(precision,false),"formats":formats,"restorable":restorable}));
                } else {
                    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                    print!(
                        "{id}\t{}\t{}\t{}",
                        clean(&title),
                        clean(&author),
                        date.with_timezone(&Local).format("%Y-%m-%d %H:%M")
                    );
                    if !formats.is_empty() {
                        print!("\t{}", formats.join(", "));
                    }
                    if !restorable {
                        print!("\t(not restorable)");
                    }
                    println!();
                }
            }
            output[heading.to_lowercase()] = rows.into();
        }
        if machine {
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
    } else {
        let (n, errors): (usize, Vec<String>) = serde_json::from_value(data.clone())?;
        let message = match (action, formats, n) {
            ("delete", _, 1) => "One entry permanently deleted".to_owned(),
            ("delete", _, _) => format!("{n} entries permanently deleted"),
            (_, true, 1) => "The formats of one book restored".into(),
            (_, true, _) => format!("The formats of {n} books restored"),
            (_, false, 1) => "One book restored".into(),
            _ => format!("{n} books restored"),
        };
        println!("{message}");
        if !errors.is_empty() {
            return Err(format!("Failed to {action}:\n{}", errors.join("\n")).into());
        }
    }
    Ok(())
}
