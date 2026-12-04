//! Exercise the mounted storage entry points used by Rune without physical USB.
use calibre_devices::{
    drivers,
    folder::{self, Storage},
};
use std::{env, io, path::Path};
fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let root = Path::new(&args[2]);
    if let Ok(path) = env::var("FIXTURE_REMOVE_BOOK")
        && args[1] == "Folder"
    {
        let book = folder::folder_books(root)?
            .into_iter()
            .find(|b| b.path == path)
            .ok_or_else(|| io::Error::other("Book not listed"))?;
        folder::remove_mounted(root, None, Storage::Main, &book)?;
        return Ok(());
    }
    if args[1] == "Folder" {
        let id = env::var("FIXTURE_BOOK_ID")
            .unwrap()
            .parse()
            .map_err(io::Error::other)?;
        let book = folder::send_to_folder(root, Path::new(&args[3]), id)?;
        println!("{}", serde_json::to_string(&[book])?);
        return Ok(());
    }
    let mut profile = drivers()
        .into_iter()
        .filter_map(|d| d.profile)
        .find(|p| p.config == args[1])
        .ok_or_else(|| io::Error::other("Unknown model"))?;
    profile.main_storage = env::var_os("FIXTURE_SONY_MAIN").map(std::path::PathBuf::from);
    profile.apply_usb_revision(
        env::var("FIXTURE_USB_PRODUCT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4),
        0x100,
    );
    let storage = if std::env::var_os("FIXTURE_READER_CARD").is_some() {
        Storage::CardA
    } else {
        Storage::Main
    };
    if let Ok(path) = env::var("FIXTURE_REMOVE_BOOK") {
        let book = folder::mounted_books(root, &profile, storage)?
            .into_iter()
            .find(|b| b.path == path)
            .ok_or_else(|| io::Error::other(format!("Book not listed: {path}")))?;
        folder::remove_mounted(root, Some(&profile), storage, &book)?;
        return Ok(());
    }
    if let Ok(cmd) = env::var("FIXTURE_SHELF_ACTION") {
        use calibre_devices::kobo_shelves::{Action, edit};
        let action = match cmd.as_str() {
            "add" => Action::Add,
            "create" => Action::CreateAndAdd,
            "remove" => Action::Remove,
            "configured" => Action::Configured,
            _ => return Err(io::Error::other("Invalid test shelf action")),
        };
        let count = edit(
            root,
            &profile,
            storage,
            &args[3],
            args.get(4).map(String::as_str).unwrap_or(""),
            action,
        )
        .map_err(io::Error::other)?;
        println!("{count}");
        return Ok(());
    }
    let books = if let Some(library) = args.get(3) {
        vec![folder::send_mounted(
            root,
            Path::new(library),
            env::var("FIXTURE_BOOK_ID")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1),
            &profile,
            storage,
        )?]
    } else {
        let library = env::var_os("FIXTURE_SONY_LIBRARY").map(std::path::PathBuf::from);
        folder::open_mounted_for_library(root, &profile, storage, library.as_deref())?
    };
    println!("{}", serde_json::to_string(&books)?);
    Ok(())
}
