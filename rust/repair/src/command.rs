use super::{Mode, preview};
use std::{path::PathBuf, sync::atomic::AtomicBool};
pub fn cli(mut args: Vec<String>) -> Result<(), String> {
    if args.iter().any(|v| v == "-h" || v == "--help") {
        println!(
            "Usage: calibre-repair --with-library FOLDER [--mode merge|wipe] [--apply] ID...\nPreview verified ebook-edition repairs. --apply commits the displayed changes to the catalogue. Wipe also clears personal comments, tags and ratings on verified books."
        );
        return Ok(());
    }
    fn value(args: &mut Vec<String>, k: &str) -> Result<Option<String>, String> {
        if let Some(i) = args.iter().position(|v| v == k) {
            args.remove(i);
            if i == args.len() {
                return Err(format!("Missing {k} value"));
            }
            return Ok(Some(args.remove(i)));
        }
        Ok(None)
    }
    let root = PathBuf::from(
        value(&mut args, "--with-library")?
            .or_else(|| std::env::var("CALIBRE_RUNE_LIBRARY").ok())
            .ok_or("Choose a library with --with-library FOLDER")?,
    );
    let mode = match value(&mut args, "--mode")?.as_deref() {
        None | Some("merge") => Mode::Merge,
        Some("wipe") => Mode::Wipe,
        _ => return Err("Choose --mode merge or --mode wipe".into()),
    };
    let apply = if let Some(i) = args.iter().position(|s| s == "--apply") {
        args.remove(i);
        true
    } else {
        false
    };
    let ids = args
        .iter()
        .flat_map(|s| s.split(','))
        .map(|s| {
            s.parse::<i64>()
                .map_err(|_| format!("Invalid book ID: {s}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Err("Select one or more book IDs".into());
    }
    let previews = preview(&root, &ids, mode, &AtomicBool::new(false))?;
    let mut failed = false;
    for p in previews {
        println!("#{} {}", p.id, p.title);
        if let Some(reason) = &p.skipped {
            println!("Skipped: {reason}");
        } else if !p.actionable() {
            println!("Up to date");
        }
        for s in p.descriptions() {
            println!("  {s}");
        }
        for s in &p.notes {
            println!("  {s}");
        }
        if apply && p.actionable() {
            match p.apply(&root) {
                Ok(_) => println!("Applied"),
                Err(e) => {
                    println!("Skipped: {e}");
                    failed = true;
                }
            }
        }
    }
    if failed {
        Err("Some books changed or could not be saved".into())
    } else {
        Ok(())
    }
}
