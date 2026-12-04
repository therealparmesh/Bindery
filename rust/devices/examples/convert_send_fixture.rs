//! Drive the conversion decision and the normal folder transport with an isolated library.
use calibre_catalogue::library::Library;
use calibre_devices::{
    conversion::{self, Offer},
    folder,
};
use serde_json::json;
use std::{env, io, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let args: Vec<_> = env::args().collect();
    if args[1] == "confirmations" {
        match args[2].as_str() {
            "on" => conversion::set_auto_confirm(true)?,
            "off" => conversion::set_auto_confirm(false)?,
            "show" => {}
            _ => return Err("Unknown confirmation action".into()),
        }
        println!("{}", conversion::auto_confirm()?);
        return Ok(());
    }
    let lib = Library::open(Path::new(&args[1]))?;
    let book = lib.books.first().ok_or("Empty test library")?;
    let accepted = args[3].split(',').map(str::to_owned).collect::<Vec<_>>();
    let mut status = "sent";
    let mut chosen = None;
    match Offer::for_book(&lib.root, book, &accepted) {
        Ok(None) => {}
        Ok(Some(offer)) => {
            chosen = Some((offer.input.clone(), offer.output.clone()));
            if args[4] == "accept" || conversion::auto_confirm()? {
                offer.attach(&lib.root, book.id)?;
            } else {
                status = "declined";
            }
        }
        Err(e)
            if e.kind() == io::ErrorKind::Other
                && e.to_string().starts_with("No book format accepted") =>
        {
            status = "unavailable"
        }
        Err(e) => return Err(e.into()),
    }
    let mut path = None;
    if status == "sent" {
        let mut profile = folder::Profile::folder();
        profile.formats = accepted;
        let sent = folder::send_mounted(
            Path::new(&args[2]),
            &lib.root,
            book.id,
            &profile,
            folder::Storage::Main,
        )?;
        path = Some(sent.path);
    }
    println!("{}", json!({"status":status,"offer":chosen,"path":path}));
    Ok(())
}
