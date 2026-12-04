use super::{Result, flag, pop_value};
use calibre_catalogue::server::{Scheme, Sharing, accounts::Users, tls_config};
use std::{io::Read, net::ToSocketAddrs, path::PathBuf};
const HELP: &str = "Usage: calibre-server [options] [library folders ...]
Serve one or more libraries over HTTP or HTTPS.

  --listen-on ADDRESS            Interface to bind
  --port PORT                    Listening port, default 8080
  --enable-auth                  Require an account for all requests
  --auth-mode MODE               auto, digest or basic
  --userdb FILE                  Server user database
  --manage-users -- COMMAND      Add, remove or restrict users
  --ssl-certfile FILE            PEM certificate chain
  --ssl-keyfile FILE             PEM private key
  --enable-local-write           Allow writes from local command-line clients
  --disable-use-bonjour          Disable service announcements
  --version                      Show the server version
  -h, --help                     Show this help";
fn user_path() -> Result<PathBuf> {
    let p = std::env::var_os("CALIBRE_CONFIG_DIRECTORY")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(target_os = "macos") {
                dirs::home_dir().map(|p| p.join("Library/Preferences/calibre"))
            } else {
                dirs::config_dir().map(|p| p.join("calibre"))
            }
        })
        .ok_or("Cannot locate the configuration directory")?;
    Ok(p.join("server-users.sqlite"))
}
fn users(db: Users, mut args: Vec<String>) -> Result<()> {
    if args.first().is_some_and(|a| a == "--") {
        args.remove(0);
    }
    let help = "User management commands: add [--readonly] USER [PASSWORD], list, chpass USER [PASSWORD], remove USER, readonly USER set|reset|toggle|show, change_set_password USER set|reset|toggle|show, libraries --action allow-all|allow|block|per-library|show USER [LIBRARIES]";
    if args.is_empty()
        || args
            .iter()
            .any(|a| matches!(a.as_str(), "help" | "-h" | "--help"))
    {
        println!("{help}");
        return Ok(());
    }
    let command = args.remove(0);
    let ro = flag(&mut args, &["--readonly"]);
    let action = pop_value(&mut args, &["--action"])?.unwrap_or_else(|| "show".into());
    let name = args.first().map(String::as_str).unwrap_or("");
    match command.as_str() {
        "list" if args.is_empty() => {
            for n in db.names()? {
                println!("{n}");
            }
        }
        "add" | "chpass" if (1..=2).contains(&args.len()) => {
            let mut pw = args.get(1).cloned().unwrap_or_default();
            if args.len() == 1 {
                std::io::stdin().read_to_string(&mut pw)?;
                pw.truncate(pw.trim_end_matches(['\n', '\r']).len());
            }
            if command == "add" {
                db.add(name, &pw, ro)?
            } else {
                db.passwd(name, &pw)?
            }
        }
        "remove" if args.len() == 1 => db.remove(name)?,
        "readonly" | "change_set_password" if args.len() == 2 => {
            let yes = if command == "readonly" {
                db.readonly(name, &args[1])?
            } else {
                db.change_set_password(name, &args[1])?
            };
            if args[1] == "show" {
                print!("{}", if yes { "set" } else { "reset" });
            }
        }
        "libraries" if !args.is_empty() => {
            let r = db.libraries(name, &action, &args[1..])?;
            if action == "show" {
                if r.allowed_library_names.is_empty()
                    && r.blocked_library_names.is_empty()
                    && r.library_restrictions.is_empty()
                {
                    println!("{name} has no library restrictions")
                }
                for (label, items) in [
                    ("Allowed", r.allowed_library_names),
                    ("Blocked", r.blocked_library_names),
                ] {
                    if !items.is_empty() {
                        println!("{label}:");
                        for n in items {
                            println!("\t{n}")
                        }
                    }
                }
                if !r.library_restrictions.is_empty() {
                    println!("Per Library:");
                    for (n, q) in r.library_restrictions {
                        println!("\t{n}\n\t\t{q}")
                    }
                }
            }
        }
        _ => return Err(help.into()),
    }
    Ok(())
}
pub fn run(mut args: Vec<String>) -> Result<()> {
    let split = args.iter().position(|a| a == "--");
    let management = split.map(|i| args.split_off(i + 1));
    if split.is_some() {
        args.pop();
    }
    if args.iter().any(|a| a == "--version") {
        println!("calibre-server (calibre 9.20)");
        return Ok(());
    }
    if flag(&mut args, &["--help", "-h"]) {
        println!("{HELP}");
        return Ok(());
    }
    let path = pop_value(&mut args, &["--userdb"])?.map(PathBuf::from);
    if flag(&mut args, &["--manage-users"]) {
        let rest = management.unwrap_or(args);
        return users(Users::open(&path.unwrap_or(user_path()?))?, rest);
    }
    if let Some(rest) = management {
        args.extend(rest);
    }
    let host = pop_value(&mut args, &["--listen-on"])?.unwrap_or_else(|| "127.0.0.1".into());
    let port = pop_value(&mut args, &["--port"])?
        .unwrap_or_else(|| "8080".into())
        .parse::<u16>()?;
    let auth = flag(&mut args, &["--enable-auth"]);
    flag(&mut args, &["--disable-auth"]);
    let mode = pop_value(&mut args, &["--auth-mode"])?.unwrap_or_else(|| "auto".into());
    let local = flag(&mut args, &["--enable-local-write"]);
    flag(&mut args, &["--disable-local-write"]);
    flag(&mut args, &["--disable-use-bonjour"]);
    let cert = pop_value(&mut args, &["--ssl-certfile"])?;
    let key = pop_value(&mut args, &["--ssl-keyfile"])?;
    let tls = match (cert, key) {
        (Some(c), Some(k)) => Some(tls_config(c.as_ref(), k.as_ref())?),
        (None, None) => None,
        _ => return Err("Specify both a certificate and a private key".into()),
    };
    let scheme = match mode.as_str() {
        "auto" if tls.is_some() => Scheme::Basic,
        "auto" | "digest" => Scheme::Digest,
        "basic" => Scheme::Basic,
        _ => return Err("Unknown authentication mode".into()),
    };
    if let Some(arg) = args.iter().find(|s| s.starts_with('-')) {
        return Err(format!("Unsupported server option: {arg}").into());
    }
    let mut roots = args.into_iter().map(PathBuf::from).collect::<Vec<_>>();
    if roots.is_empty()
        && let Some(root) = calibre_catalogue::preferences::last_library()
    {
        roots.push(root);
    }
    let addr = (host.as_str(), port)
        .to_socket_addrs()?
        .next()
        .ok_or("No listening address")?;
    let protocol = if tls.is_some() { "https" } else { "http" };
    let auth = if auth {
        Some((Users::open(&path.unwrap_or(user_path()?))?, scheme))
    } else {
        None
    };
    let server = Sharing::configured(&roots, addr, local, auth, tls)?;
    println!("Listening at {protocol}://{}/opds", server.address);
    loop {
        std::thread::park()
    }
}
