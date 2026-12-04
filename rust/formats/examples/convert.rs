//! Two-path driver for cross-reader interoperability tests.
use std::{env, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [source, destination] = args.as_slice() {
        match calibre_formats::convert(Path::new(source), Path::new(destination)) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) => eprintln!("{e}"),
        }
    } else {
        eprintln!("Usage: convert INPUT OUTPUT");
    }
    ExitCode::FAILURE
}
