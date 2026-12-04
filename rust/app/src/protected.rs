use crate::{Result, pop_value};
use calibre_catalogue::protected::{self, Duplicates, kobo::Library};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
const HELP: &str = "calibre-import kobo-list FOLDER\ncalibre-import kobo-add FOLDER --with-library LIBRARY [--key-file FILE] [--duplicates skip|format|new] ID...\ncalibre-import kobo-export FOLDER ID DESTINATION.epub [--key-file FILE]\ncalibre-import add FILE --with-library LIBRARY --key-file FILE\ncalibre-import export FILE DESTINATION --key-file FILE";
fn export(temp: &Path, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut out = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut std::fs::File::open(temp)?, out.as_file_mut())?;
    out.flush()?;
    out.as_file().sync_all()?;
    out.persist_noclobber(destination)?;
    Ok(())
}
pub fn run(mut args: Vec<String>) -> Result<()> {
    if args.is_empty() || args.iter().any(|s| s == "--help" || s == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let key = pop_value(&mut args, &["--key-file"])?.map(PathBuf::from);
    let root = pop_value(&mut args, &["--with-library"])?.map(PathBuf::from);
    let mode = match pop_value(&mut args, &["--duplicates"])?.as_deref() {
        None | Some("skip") => Duplicates::Skip,
        Some("format") => Duplicates::AddMissingFormat,
        Some("new") => Duplicates::NewBook,
        _ => return Err("Unknown duplicate policy".into()),
    };
    let Some((command, params)) = args.split_first() else {
        return Err(HELP.into());
    };
    match (command.as_str(), params) {
        ("kobo-list", [src]) => println!(
            "{}",
            serde_json::to_string_pretty(&Library::open(Path::new(src))?.books()?)?
        ),
        ("kobo-export", [src, id, dest]) => {
            let source = Library::open(Path::new(src))?;
            let tmp = source.prepare(id, key.as_deref())?;
            export(&tmp, Path::new(dest))?;
        }
        ("kobo-add", [src, ids @ ..]) if !ids.is_empty() => {
            let root = root.ok_or("Choose a destination with --with-library")?;
            let source = Library::open(Path::new(src))?;
            let titles = source.books()?;
            let mut errors = Vec::new();
            let mut done = std::collections::HashSet::new();
            for id in ids {
                if !done.insert(id) {
                    continue;
                }
                let r = titles
                    .iter()
                    .find(|b| &b.id == id)
                    .ok_or_else(|| format!("Unknown Kobo title {id}").into())
                    .and_then(|b| protected::import_kobo(&root, &source, b, key.as_deref(), mode));
                match r {
                    Ok(Some(book)) => println!("{id}\t{book}"),
                    Ok(None) => println!("{id}\tduplicate"),
                    Err(e) => errors.push(format!("{id}: {e}")),
                }
            }
            if !errors.is_empty() {
                return Err(errors.join("\n").into());
            }
        }
        ("add", [file]) => {
            let root = root.ok_or("Choose a destination with --with-library")?;
            let id = protected::import_file(
                &root,
                Path::new(file),
                key.as_deref()
                    .ok_or("Choose an exported key or password file with --key-file")?,
            )?;
            println!(
                "{}",
                id.map(|i| i.to_string())
                    .unwrap_or_else(|| "duplicate".into())
            );
        }
        ("export", [file, dest]) => {
            let tmp = protected::open_book(
                Path::new(file),
                key.as_deref()
                    .ok_or("Choose an exported key or password file with --key-file")?,
            )?;
            export(&tmp, Path::new(dest))?;
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}
