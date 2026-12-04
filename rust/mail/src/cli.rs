use super::*;
use std::process::{Command, Stdio};
const HELP: &str = "Usage: calibre-smtp [options] [from to text]

Compose mail with sender, recipient and body, or read a complete message from stdin.

  -a, --attachment FILE       Attach a book or other file
  -s, --subject SUBJECT       Message subject
  -r, --relay HOST            Deliver via the configured SMTP server
      --port PORT             Relay port (465 for SSL, otherwise 25)
  -u, --username USER         Relay username
  -p, --password PASSWORD     Relay password
  -e, --encryption-method M   TLS (STARTTLS), SSL (implicit TLS), or NONE
      --cafile FILE           Additional PEM-encoded root certificates
      --dont-verify-server-certificate
  -l, --localhost HOST        Client name to use for EHLO
  -o, --outbox DIR            Save undelivered mail in this Maildir
  -t, --timeout SECONDS       Network timeout
  -f, --fork                  Deliver in the background
  -v, --verbose               Print the final delivery result
If no relay is specified, deliver directly to the recipient domain's MX servers.";
pub fn mail_cli(args: &[String]) -> Result<()> {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--version") {
        println!("calibre-smtp (calibre 9.20)");
        return Ok(());
    }
    let mut opt = Delivery::default();
    let mut pos = Vec::new();
    let mut subject = "no subject".to_owned();
    let mut file = None;
    let mut outbox = None;
    let mut verbose = false;
    let mut background = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--" {
            pos.extend(it.cloned());
            break;
        }
        if !a.starts_with('-') {
            pos.push(a.clone());
            continue;
        }
        let (k, v) = a
            .split_once('=')
            .map_or((a.as_str(), None), |(k, v)| (k, Some(v)));
        match k {
            "-f" | "--fork" => {
                background = true;
                continue;
            }
            "-v" | "-vv" | "-vvv" | "--verbose" => {
                verbose = true;
                continue;
            }
            "--dont-verify-server-certificate" => {
                opt.verify = false;
                continue;
            }
            _ => {}
        }
        let val = v
            .or_else(|| it.next().map(String::as_str))
            .ok_or_else(|| format!("{k} requires a value"))?;
        match k {
            "-r" | "--relay" => opt.relay = Some(val.into()),
            "--port" => {
                opt.port = Some(
                    val.parse()
                        .ok()
                        .filter(|&p| p > 0)
                        .ok_or("Invalid SMTP port.")?,
                )
            }
            "-u" | "--username" => opt.username = Some(val.into()),
            "-p" | "--password" => opt.password = Some(val.into()),
            "-e" | "--encryption-method" => opt.encryption = Encryption::parse(val)?,
            "-s" | "--subject" => subject = val.into(),
            "-a" | "--attachment" => file = Some(PathBuf::from(val)),
            "-l" | "--localhost" => opt.localhost = Some(val.into()),
            "-o" | "--outbox" => outbox = Some(PathBuf::from(val)),
            "--cafile" => opt.cafile = Some(val.into()),
            "-t" | "--timeout" => {
                opt.timeout = Duration::from_secs(
                    val.parse::<u64>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("Invalid SMTP timeout")?,
                )
            }
            _ => return Err(format!("Unknown mail option: {k}")),
        }
    }
    let mut raw = Vec::new();
    if pos.is_empty() {
        std::io::stdin()
            .read_to_end(&mut raw)
            .map_err(|e| e.to_string())?;
    }
    if background && env::var_os("CALIBRE_RUNE_BACKGROUND_MAIL").is_none() {
        let mut cmd = Command::new(env::current_exe().map_err(|e| e.to_string())?);
        if env::current_exe()
            .ok()
            .and_then(|p| p.file_stem().map(|name| name != "calibre-smtp"))
            .unwrap_or(true)
        {
            cmd.arg("calibre-smtp");
        }
        let mut child = cmd
            .args(args)
            .env("CALIBRE_RUNE_BACKGROUND_MAIL", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut input) = child.stdin.take() {
            input.write_all(&raw).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    let mail = match pos.as_slice() {
        [] => filter(raw)?,
        [from, to, body] => compose(from, to, &subject, body, file.as_deref())?,
        _ => return Err("Supply sender, recipient and body, or a complete email on stdin.".into()),
    };
    send_with_outbox(&opt, &mail, outbox.as_deref())?;
    if verbose {
        println!("Delivered email to {} recipient(s).", mail.env.to().len());
    }
    Ok(())
}
