//! Preserve terminal I/O, working directory, environment and (on Unix) process identity.
mod completion;

use std::env;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(tool) = args.next() else {
        eprintln!("Usage: calibre-compat TOOL [ARG ...]");
        return ExitCode::from(2);
    };
    let Some(name) = tool.to_str() else {
        eprintln!("calibre-compat: invalid tool name");
        return ExitCode::from(2);
    };
    if name == "--list-tools" {
        for tool in calibre_compat::COMMANDS {
            println!("{tool}");
        }
        return ExitCode::SUCCESS;
    }
    if !calibre_compat::COMMANDS.contains(&name) {
        eprintln!("calibre-compat: unknown calibre tool '{name}'");
        return ExitCode::from(2);
    }
    let mut cmd = match calibre_compat::command(name) {
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("calibre-compat: {err}");
            return ExitCode::from(if err.kind() == io::ErrorKind::InvalidInput {
                2
            } else {
                127
            });
        }
    };
    let mut fallback_log = env::var_os("RUST_ANYTHING_FALLBACK_LOG")
        .and_then(|path| OpenOptions::new().append(true).create(true).open(path).ok());
    if name == "calibre-complete"
        && env::var_os("RUST_ANYTHING_UNIT_COMPLETION").as_deref()
            != Some(std::ffi::OsStr::new("original"))
        && let Some(output) = completion::complete(&cmd)
    {
        return match io::stdout().lock().write_all(output.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("calibre-compat: {err}");
                ExitCode::FAILURE
            }
        };
    }
    cmd.args(args);
    if let Some(ref mut log) = fallback_log {
        let _ = writeln!(log, "{name}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        eprintln!("calibre-compat: could not execute {name}: {err}");
        ExitCode::from(if err.kind() == io::ErrorKind::NotFound {
            127
        } else {
            126
        })
    }
    #[cfg(not(unix))]
    match cmd.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(err) => {
            eprintln!("calibre-compat: could not execute {name}: {err}");
            ExitCode::from(126)
        }
    }
}
