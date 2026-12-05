//! Native MIME composition, MX lookup, SMTP delivery and Maildir storage.
use hickory_resolver::{Resolver, error::ResolveErrorKind, proto::op::ResponseCode};
use lettre::{
    Address, Message, SmtpTransport, Transport,
    address::Envelope,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
    transport::smtp::{
        authentication::Credentials,
        client::{Certificate, Tls, TlsParameters},
        extension::ClientId,
    },
};
use mailparse::MailAddr;
use std::{
    collections::BTreeSet,
    env,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
mod cli;
mod settings;
pub use cli::mail_cli;
pub use settings::AccountDraft;
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq)]
enum Encryption {
    StartTls,
    Implicit,
    None,
}
impl Encryption {
    fn parse(v: &str) -> Result<Self> {
        match v.to_uppercase().as_str() {
            "SSL" => Ok(Self::Implicit),
            "TLS" | "STARTTLS" => Ok(Self::StartTls),
            "NONE" => Ok(Self::None),
            _ => Err("Choose TLS, SSL or NONE.".into()),
        }
    }
}
#[derive(Clone)]
struct Delivery {
    relay: Option<String>,
    port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
    encryption: Encryption,
    localhost: Option<String>,
    timeout: Duration,
    cafile: Option<PathBuf>,
    verify: bool,
}
impl Default for Delivery {
    fn default() -> Self {
        Self {
            relay: None,
            port: None,
            username: None,
            password: None,
            encryption: Encryption::StartTls,
            localhost: None,
            timeout: Duration::from_secs(30),
            cafile: None,
            verify: true,
        }
    }
}
struct Mail {
    env: Envelope,
    raw: Vec<u8>,
}
fn parsed_addresses(v: &str) -> Result<Vec<Address>> {
    let list = mailparse::addrparse(v).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in list.iter() {
        match item {
            MailAddr::Single(a) => out.push(a.addr.parse().map_err(|_| "Invalid email address")?),
            MailAddr::Group(g) => {
                for a in &g.addrs {
                    out.push(a.addr.parse().map_err(|_| "Invalid email address")?);
                }
            }
        }
    }
    Ok(out)
}
fn compose(
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
    attachment: Option<&Path>,
) -> Result<Mail> {
    let mut builder = Message::builder()
        .from(from.parse().map_err(|_| "Invalid sender address")?)
        .subject(subject);
    for recipient in to
        .parse::<lettre::message::Mailboxes>()
        .map_err(|_| "Invalid recipient address")?
    {
        builder = builder.to(recipient);
    }
    let message = if let Some(path) = attachment {
        let name = path
            .file_name()
            .ok_or("Select a book file.")?
            .to_string_lossy()
            .into_owned();
        let data = fs::read(path).map_err(|e| format!("Could not read attachment: {e}"))?;
        let mime = ContentType::parse(mime_guess::from_path(path).first_or_octet_stream().as_ref())
            .map_err(|e| e.to_string())?;
        builder.multipart(
            MultiPart::mixed()
                .singlepart(SinglePart::plain(body.to_owned()))
                .singlepart(Attachment::new(name).body(data, mime)),
        )
    } else {
        builder.singlepart(SinglePart::plain(body.to_owned()))
    }
    .map_err(|e| e.to_string())?;
    Ok(Mail {
        env: message.envelope().clone(),
        raw: message.formatted(),
    })
}
fn filter(raw: Vec<u8>) -> Result<Mail> {
    let (headers, body) = mailparse::parse_headers(&raw).map_err(|e| e.to_string())?;
    let mut from = None;
    let mut recipients = Vec::new();
    for h in &headers {
        match h.get_key_ref().to_ascii_lowercase().as_str() {
            "from" if from.is_none() => from = parsed_addresses(&h.get_value())?.into_iter().next(),
            "to" | "cc" | "bcc" => recipients.extend(parsed_addresses(&h.get_value())?),
            _ => {}
        }
    }
    let from = from.ok_or("Email from STDIN does not specify a sender")?;
    if recipients.is_empty() {
        return Err("Email from STDIN does not specify any recipients".into());
    }
    // Keep blind recipients in the envelope, excluding their header (including its continuations) from the wire.
    let mut result = Vec::with_capacity(raw.len());
    let mut skip = false;
    for line in raw[..body].split_inclusive(|c| *c == b'\n') {
        if !matches!(line.first(), Some(b' ' | b'\t')) {
            skip = line
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"bcc:"));
        }
        if !skip {
            result.extend_from_slice(line);
        }
    }
    result.extend_from_slice(&raw[body..]);
    Ok(Mail {
        env: Envelope::new(Some(from), recipients).map_err(|e| e.to_string())?,
        raw: result,
    })
}
fn sort_mx(domain: &str, mut records: Vec<(u16, String)>) -> Result<Vec<String>> {
    if records.is_empty() {
        return Ok(vec![domain.to_owned()]);
    }
    if records.iter().any(|(_, name)| name == ".") {
        return Err(format!("{domain} explicitly accepts no email (null MX)."));
    }
    records.sort_by_key(|r| r.0);
    let mut seen = BTreeSet::new();
    Ok(records
        .into_iter()
        .map(|(_, host)| host.trim_end_matches('.').to_lowercase())
        .filter(|h| !h.is_empty() && seen.insert(h.clone()))
        .collect())
}
fn mx(domain: &str) -> Result<Vec<String>> {
    let dns = Resolver::from_system_conf().map_err(|e| e.to_string())?;
    lookup_mx(&dns, domain)
}
fn lookup_mx(dns: &Resolver, domain: &str) -> Result<Vec<String>> {
    match dns.mx_lookup(domain) {
        Ok(records) => sort_mx(
            domain,
            records
                .iter()
                .map(|r| (r.preference(), r.exchange().to_utf8()))
                .collect(),
        ),
        Err(e)
            if matches!(
                e.kind(),
                ResolveErrorKind::NoRecordsFound {
                    response_code: ResponseCode::NoError,
                    ..
                }
            ) =>
        {
            sort_mx(domain, Vec::new())
        }
        Err(e) => Err(format!("Could not look up MX records for {domain}: {e}")),
    }
}
fn transport(host: &str, opt: &Delivery, relay: bool) -> Result<SmtpTransport> {
    let mut builder = SmtpTransport::builder_dangerous(host)
        .port(if relay {
            opt.port
                .unwrap_or(if opt.encryption == Encryption::Implicit {
                    465
                } else {
                    25
                })
        } else {
            25
        })
        .timeout(Some(opt.timeout));
    if let Some(name) = &opt.localhost {
        if name.contains(['\r', '\n']) {
            return Err("Invalid local hostname".into());
        }
        builder = builder.hello_name(ClientId::Domain(name.clone()));
    }
    if relay {
        if opt.encryption != Encryption::None {
            let mut tls = TlsParameters::builder(host.to_owned());
            if let Some(p) = &opt.cafile {
                let pem = fs::read_to_string(p).map_err(|e| e.to_string())?;
                let mut count = 0;
                for part in pem.split_inclusive("-----END CERTIFICATE-----") {
                    if !part.contains("-----BEGIN CERTIFICATE-----") {
                        continue;
                    }
                    tls = tls.add_root_certificate(
                        Certificate::from_pem(part.trim().as_bytes()).map_err(|e| e.to_string())?,
                    );
                    count += 1;
                }
                if count == 0 {
                    return Err("No CA certificates found in the certificate file.".into());
                }
            }
            if !opt.verify {
                tls = tls
                    .dangerous_accept_invalid_certs(true)
                    .dangerous_accept_invalid_hostnames(true);
            }
            let params = tls.build().map_err(|e| e.to_string())?;
            builder = builder.tls(if opt.encryption == Encryption::Implicit {
                Tls::Wrapper(params)
            } else {
                Tls::Required(params)
            });
        }
        match (&opt.username, &opt.password) {
            (Some(u), Some(p)) => {
                builder = builder.credentials(Credentials::new(u.clone(), p.clone()))
            }
            (None, None) => {}
            _ => return Err("Specify both the relay username and password.".into()),
        }
    }
    Ok(builder.build())
}
fn deliver(opt: &Delivery, mail: &Mail) -> Result<()> {
    if let Some(host) = &opt.relay {
        return transport(host, opt, true)?
            .send_raw(&mail.env, &mail.raw)
            .map(|_| ())
            .map_err(|e| format!("Relay {host}: {e}"));
    }
    for to in mail.env.to() {
        let envelope =
            Envelope::new(mail.env.from().cloned(), vec![to.clone()]).map_err(|e| e.to_string())?;
        let hosts = mx(to.domain())?;
        let mut last = None;
        for host in hosts {
            match transport(&host, opt, false)?.send_raw(&envelope, &mail.raw) {
                Ok(_) => {
                    last = None;
                    break;
                }
                Err(e) => {
                    let permanent = e.is_permanent();
                    last = Some(format!("{host}: {e}"));
                    if permanent {
                        break;
                    }
                }
            }
        }
        if let Some(err) = last {
            return Err(format!("Direct delivery to {to} failed: {err}"));
        }
    }
    Ok(())
}
fn save_failed(root: &Path, raw: &[u8]) -> Result<PathBuf> {
    for name in ["tmp", "new", "cur"] {
        fs::create_dir_all(root.join(name)).map_err(|e| e.to_string())?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    let temp = root.join("tmp").join(&id);
    let dest = root.join("new").join(&id);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|e| e.to_string())?;
    let result = file
        .write_all(raw)
        .and_then(|_| file.sync_all())
        .and_then(|_| {
            drop(file);
            fs::rename(&temp, &dest)
        });
    if let Err(e) = result {
        let _ = fs::remove_file(temp);
        return Err(e.to_string());
    }
    Ok(dest)
}

#[derive(Clone)]
pub struct Reader {
    pub address: String,
    pub label: String,
    pub formats: Vec<String>,
    pub subject: String,
    pub default: bool,
}
pub struct Settings {
    from: String,
    delivery: Delivery,
    pub readers: Vec<Reader>,
}
fn config_dir() -> Option<PathBuf> {
    env::var_os("CALIBRE_CONFIG_DIRECTORY")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(target_os = "macos") {
                dirs::home_dir().map(|p| p.join("Library/Preferences/calibre"))
            } else {
                dirs::config_dir().map(|p| p.join("calibre"))
            }
        })
}
impl Settings {
    pub fn load() -> Result<Self> {
        let path = config_dir()
            .ok_or("No configuration directory")?
            .join("smtp.py.json");
        let data = fs::read(&path)
            .map_err(|e| format!("Could not read email settings at {}: {e}", path.display()))?;
        Self::from_json(&data)
    }
    fn from_json(data: &[u8]) -> Result<Self> {
        let json: serde_json::Value = serde_json::from_slice(data).map_err(|e| e.to_string())?;
        let get = |key: &str| {
            json[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        };
        let from = get("from_").ok_or("No sender address configured.")?;
        let relay = get("relay_host");
        let password = get("relay_password")
            .map(|hex| {
                if !hex.is_ascii() || hex.len() % 2 != 0 {
                    return Err("Invalid encoded relay password".to_owned());
                }
                let bytes = (0..hex.len())
                    .step_by(2)
                    .map(|i| {
                        u8::from_str_radix(&hex[i..i + 2], 16)
                            .map_err(|_| "Invalid encoded relay password".to_owned())
                    })
                    .collect::<Result<Vec<_>>>()?;
                String::from_utf8(bytes).map_err(|_| "Invalid encoded relay password".into())
            })
            .transpose()?;
        let delivery = Delivery {
            relay,
            port: json["relay_port"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok()),
            username: get("relay_username"),
            password,
            encryption: Encryption::parse(json["encryption"].as_str().unwrap_or("TLS"))?,
            ..Default::default()
        };
        let mut readers = Vec::new();
        if let Some(accounts) = json["accounts"].as_object() {
            for (addr, settings) in accounts {
                addr.parse::<Mailbox>()
                    .map_err(|_| "Invalid saved reader email address")?;
                readers.push(Reader {
                    address: addr.clone(),
                    label: json["aliases"][addr].as_str().unwrap_or(addr).to_owned(),
                    formats: settings[0]
                        .as_str()
                        .unwrap_or_default()
                        .split([',', ' '])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_ascii_uppercase)
                        .collect(),
                    subject: json["subjects"][addr]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    default: settings[2].as_bool().unwrap_or(false),
                });
            }
        }
        readers.sort_by(|a, b| b.default.cmp(&a.default).then(a.label.cmp(&b.label)));
        Ok(Self {
            from,
            delivery,
            readers,
        })
    }
    pub fn send_book(&self, reader: &Reader, title: &str, path: &Path) -> Result<()> {
        let subject = if reader.subject.trim().is_empty() {
            title.to_owned()
        } else {
            reader.subject.replace("{title}", title)
        };
        let msg = compose(&self.from, &reader.address, &subject, title, Some(path))?;
        deliver(&self.delivery, &msg)
    }
}

fn send_with_outbox(opt: &Delivery, mail: &Mail, outbox: Option<&Path>) -> Result<()> {
    let Some(root) = outbox else {
        return deliver(opt, mail);
    };
    let mut failed = Vec::new();
    let mut failures = Vec::new();
    if opt.relay.is_none() {
        for recipient in mail.env.to() {
            let one = Mail {
                env: Envelope::new(mail.env.from().cloned(), vec![recipient.clone()])
                    .map_err(|e| e.to_string())?,
                raw: mail.raw.clone(),
            };
            if let Err(e) = deliver(opt, &one) {
                failed.push(recipient.clone());
                failures.push(e);
            }
        }
    } else if let Err(e) = deliver(opt, mail) {
        failed.extend_from_slice(mail.env.to());
        failures.push(e);
    }
    if failures.is_empty() {
        return Ok(());
    }
    let (_, body) = mailparse::parse_headers(&mail.raw).map_err(|e| e.to_string())?;
    let mut saved = format!(
        "To: {}\r\n",
        failed
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
    .into_bytes();
    let mut skip = false;
    for line in mail.raw[..body].split_inclusive(|c| *c == b'\n') {
        if !matches!(line.first(), Some(b' ' | b'\t')) {
            skip = line.split(|c| *c == b':').next().is_some_and(|k| {
                [b"to".as_slice(), b"cc", b"bcc"]
                    .iter()
                    .any(|v| k.eq_ignore_ascii_case(v))
            });
        }
        if !skip {
            saved.extend_from_slice(line);
        }
    }
    saved.extend_from_slice(&mail.raw[body..]);
    let dest = save_failed(root, &saved)?;
    Err(format!(
        "{}. Saved undelivered mail to {}",
        failures.join("; "),
        dest.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };
    type SmtpCapture = (Vec<String>, Vec<u8>);
    fn relay(reject: bool) -> (u16, thread::JoinHandle<SmtpCapture>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = thread::spawn(move || {
            let (mut output, _) = listener.accept().unwrap();
            output
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut input = BufReader::new(output.try_clone().unwrap());
            output.write_all(b"220 localhost test\r\n").unwrap();
            let mut lines = Vec::new();
            let mut data = Vec::new();
            let mut body = false;
            loop {
                let mut raw = Vec::new();
                if input.read_until(b'\n', &mut raw).unwrap() == 0 {
                    break;
                }
                if body {
                    if raw == b".\r\n" {
                        body = false;
                        output.write_all(b"250 accepted\r\n").unwrap();
                    } else {
                        data.extend(raw);
                    }
                    continue;
                }
                let line = String::from_utf8_lossy(&raw).trim().to_owned();
                let response = if line.starts_with("EHLO") {
                    "250-localhost\r\n250 AUTH PLAIN LOGIN\r\n"
                } else if line.starts_with("AUTH") {
                    "235 authenticated\r\n"
                } else if line.starts_with("RCPT") && reject {
                    "550 no recipient\r\n"
                } else if line == "DATA" {
                    body = true;
                    "354 send\r\n"
                } else if line == "QUIT" {
                    output.write_all(b"221 bye\r\n").unwrap();
                    break;
                } else {
                    "250 OK\r\n"
                };
                lines.push(line);
                output.write_all(response.as_bytes()).unwrap();
            }
            (lines, data)
        });
        (port, worker)
    }
    fn local(port: u16) -> Delivery {
        Delivery {
            relay: Some("127.0.0.1".into()),
            port: Some(port),
            encryption: Encryption::None,
            timeout: Duration::from_secs(3),
            ..Default::default()
        }
    }
    #[test]
    fn relay_book_attachment_and_login() {
        let tmp = tempfile::tempdir().unwrap();
        let book = tmp.path().join("night sky.epub");
        fs::write(&book, b"fixture-book-content").unwrap();
        let msg = compose(
            "Sender <sender@example.test>",
            "Reader <reader@example.test>",
            "fixture",
            "Reader delivery",
            Some(&book),
        )
        .unwrap();
        let (port, receiver) = relay(false);
        let mut conf = local(port);
        conf.username = Some("reader".into());
        conf.password = Some("test-only".into());
        deliver(&conf, &msg).unwrap();
        let (commands, bytes) = receiver.join().unwrap();
        assert!(commands.iter().any(|s| s.starts_with("AUTH PLAIN")));
        assert!(
            commands
                .iter()
                .any(|s| s == "RCPT TO:<reader@example.test>")
        );
        let parsed = mailparse::parse_mail(&bytes).unwrap();
        assert_eq!(
            parsed.subparts[1].get_body_raw().unwrap(),
            b"fixture-book-content"
        );
        assert_eq!(parsed.subparts[1].ctype.mimetype, "application/epub+zip");
    }
    #[test]
    fn preferences_save_reopen_rename_and_deliver() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config/smtp.py.json");
        let mut first = AccountDraft::at(&path, None).unwrap();
        first.sender = "sender@example.test".into();
        first.recipient = "backup@example.test".into();
        first.label = "Backup reader".into();
        first.save_at(&path).unwrap();
        let mut imported: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        imported["unrelated_json"] = serde_json::json!({"keep":true});
        imported["subjects"] = serde_json::json!({"backup@example.test":"Book {title}"});
        fs::write(&path, serde_json::to_vec(&imported).unwrap()).unwrap();

        let (port, server) = relay(false);
        let mut edit = AccountDraft::at(&path, None).unwrap();
        edit.recipient = "old@example.test".into();
        edit.formats = "EPUB, PDF".into();
        edit.relay = "127.0.0.1".into();
        edit.port = port.to_string();
        edit.security = "NONE".into();
        edit.username = "local-user".into();
        edit.password = "local-only".into();
        edit.save_at(&path).unwrap();
        let mut rename = AccountDraft::at(&path, Some("old@example.test")).unwrap();
        assert_eq!(rename.formats, "EPUB,PDF");
        assert!(rename.password.is_empty());
        rename.recipient = "reader@example.test".into();
        rename.label = "Second reader".into();
        rename.save_at(&path).unwrap();
        let data = fs::read(&path).unwrap();
        let stored: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(stored["unrelated_json"]["keep"], true);
        assert_eq!(stored["subjects"]["backup@example.test"], "Book {title}");
        assert_eq!(stored["accounts"]["backup@example.test"][2], true);
        assert!(stored["accounts"].get("old@example.test").is_none());
        assert!(
            !String::from_utf8(data.clone())
                .unwrap()
                .contains("local-only")
        );
        let loaded = Settings::from_json(&data).unwrap();
        let reader = loaded
            .readers
            .iter()
            .find(|r| r.label == "Second reader")
            .unwrap();
        let book = tmp.path().join("fixture.epub");
        fs::write(&book, b"saved account attachment").unwrap();
        loaded.send_book(reader, "Saved title", &book).unwrap();
        let (commands, raw) = server.join().unwrap();
        assert!(commands.iter().any(|c| c.starts_with("AUTH PLAIN")));
        assert!(commands.contains(&"RCPT TO:<reader@example.test>".into()));
        let parsed = mailparse::parse_mail(&raw).unwrap();
        assert_eq!(
            parsed.subparts[1].get_body_raw().unwrap(),
            b"saved account attachment"
        );
    }
    #[test]
    fn raw_mail_hides_blind_recipients() {
        let raw=b"From: sender@example.test\r\nTo: reader@example.test\r\nBcc: another@example.test,\r\n third@example.test\r\nSubject: fixture\r\n\r\nbody\r\n".to_vec();
        let msg = filter(raw).unwrap();
        assert_eq!(msg.env.to().len(), 3);
        assert!(!String::from_utf8_lossy(&msg.raw).contains("another@"));
        let (port, receiver) = relay(false);
        deliver(&local(port), &msg).unwrap();
        let (cmd, data) = receiver.join().unwrap();
        assert_eq!(cmd.iter().filter(|s| s.starts_with("RCPT TO")).count(), 3);
        assert!(data.ends_with(b"body\r\n"));
    }
    #[test]
    fn failed_delivery_goes_to_maildir_once() {
        let tmp = tempfile::tempdir().unwrap();
        let msg = compose(
            "sender@example.test",
            "reader@example.test",
            "Fixture",
            "body",
            None,
        )
        .unwrap();
        let (port, worker) = relay(true);
        assert!(send_with_outbox(&local(port), &msg, Some(tmp.path())).is_err());
        worker.join().unwrap();
        assert_eq!(fs::read_dir(tmp.path().join("tmp")).unwrap().count(), 0);
        let saved = fs::read_dir(tmp.path().join("new"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let recovered = filter(fs::read(saved).unwrap()).unwrap();
        assert_eq!(recovered.env.to(), msg.env.to());
    }
    #[test]
    fn mx_precedence_null_and_implicit() {
        assert_eq!(sort_mx("example.test", vec![]).unwrap(), ["example.test"]);
        assert!(sort_mx("example.test", vec![(0, ".".into())]).is_err());
        assert_eq!(
            sort_mx(
                "example.test",
                vec![
                    (20, "MX2.example.test.".into()),
                    (10, "mx1.example.test.".into()),
                    (30, "mx1.example.test.".into())
                ]
            )
            .unwrap(),
            ["mx1.example.test", "mx2.example.test"]
        );
    }
    #[test]
    fn required_tls_refuses_plaintext_server() {
        let (port, worker) = relay(false);
        let mut conf = local(port);
        conf.encryption = Encryption::StartTls;
        let msg = compose(
            "sender@example.test",
            "reader@example.test",
            "fixture",
            "body",
            None,
        )
        .unwrap();
        assert!(deliver(&conf, &msg).is_err());
        let (cmd, data) = worker.join().unwrap();
        assert!(data.is_empty());
        assert!(
            !cmd.iter()
                .any(|l| l.starts_with("MAIL FROM") || l.starts_with("AUTH"))
        );
    }
    #[test]
    fn saved_recipients_and_preference_order() {
        let s=Settings::from_json(br#"{"from_":"sender@example.test","relay_host":"relay.example.test","relay_port":587,"relay_username":"sender","relay_password":"74657374","encryption":"TLS","accounts":{"a@example.test":["PDF",false,false],"b@example.test":["EPUB, AZW3",false,true]},"aliases":{"b@example.test":"My reader"},"subjects":{"b@example.test":"Book: {title}"}}"#).unwrap();
        assert_eq!(s.readers[0].label, "My reader");
        assert_eq!(s.readers[0].formats, ["EPUB", "AZW3"]);
        assert_eq!(s.delivery.password.as_deref(), Some("test"));
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use hickory_resolver::{
        config::{NameServerConfigGroup, ResolverConfig, ResolverOpts},
        proto::{
            op::{Message as Dns, MessageType},
            rr::{Name, RData, Record, rdata::MX},
        },
    };
    use std::{
        io::{BufRead, BufReader},
        net::{TcpListener, UdpSocket},
        sync::Arc,
        thread,
    };
    #[test]
    fn wire_mx_lookup_uses_configured_resolver() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock.local_addr().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let server = thread::spawn(move || {
            let mut data = [0; 1024];
            let (n, src) = sock.recv_from(&mut data).unwrap();
            let req = Dns::from_vec(&data[..n]).unwrap();
            let q = req.queries()[0].clone();
            assert_eq!(q.name().to_utf8(), "reader.example.test.");
            let mut ans = Dns::new();
            ans.set_id(req.id())
                .set_message_type(MessageType::Response)
                .set_recursion_available(true)
                .add_query(q.clone());
            for (prio, host) in [(20, "backup.example.test."), (5, "first.example.test.")] {
                ans.add_answer(Record::from_rdata(
                    q.name().clone(),
                    60,
                    RData::MX(MX::new(prio, Name::from_ascii(host).unwrap())),
                ));
            }
            sock.send_to(&ans.to_vec().unwrap(), src).unwrap();
        });
        let config = ResolverConfig::from_parts(
            None,
            vec![],
            NameServerConfigGroup::from_ips_clear(&[addr.ip()], addr.port(), true),
        );
        let mut opts = ResolverOpts::default();
        opts.timeout = Duration::from_secs(2);
        opts.attempts = 1;
        let dns = Resolver::new(config, opts).unwrap();
        assert_eq!(
            lookup_mx(&dns, "reader.example.test.").unwrap(),
            ["first.example.test", "backup.example.test"]
        );
        server.join().unwrap();
    }
    fn smtp_body<S: Read + Write>(io: S, implicit: bool) {
        let mut stream = BufReader::new(io);
        if implicit {
            stream
                .get_mut()
                .write_all(b"220 localhost TLS fixture\r\n")
                .unwrap();
        }
        let mut body = false;
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if body {
                if line == ".\r\n" {
                    stream
                        .get_mut()
                        .write_all(b"250 message accepted\r\n")
                        .unwrap();
                    body = false;
                }
                continue;
            }
            let reply = if line.starts_with("EHLO") {
                "250 localhost\r\n"
            } else if line == "DATA\r\n" {
                body = true;
                "354 continue\r\n"
            } else if line == "QUIT\r\n" {
                let _ = stream.get_mut().write_all(b"221 bye\r\n");
                let _ = stream.get_mut().flush();
                break;
            } else {
                "250 OK\r\n"
            };
            stream.get_mut().write_all(reply.as_bytes()).unwrap();
            stream.get_mut().flush().unwrap();
        }
    }
    #[test]
    fn trusted_tls_and_starttls_both_deliver() {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                #[expect(
                    deprecated,
                    reason = "Match the TLS implementation selected by the SMTP client."
                )]
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap(),
        );
        let tmp = tempfile::tempdir().unwrap();
        let ca = tmp.path().join("ca.pem");
        fs::write(&ca, cert.pem()).unwrap();
        for encryption in [Encryption::Implicit, Encryption::StartTls] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let config = config.clone();
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                if encryption == Encryption::StartTls {
                    socket.write_all(b"220 localhost\r\n").unwrap();
                    let mut input = BufReader::new(socket.try_clone().unwrap());
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    assert!(line.starts_with("EHLO"));
                    socket
                        .write_all(b"250-localhost\r\n250 STARTTLS\r\n")
                        .unwrap();
                    line.clear();
                    input.read_line(&mut line).unwrap();
                    assert_eq!(line, "STARTTLS\r\n");
                    socket.write_all(b"220 begin TLS\r\n").unwrap();
                }
                smtp_body(
                    rustls::StreamOwned::new(
                        rustls::ServerConnection::new(config).unwrap(),
                        socket,
                    ),
                    encryption == Encryption::Implicit,
                );
            });
            let opt = Delivery {
                relay: Some("localhost".into()),
                port: Some(port),
                encryption,
                cafile: Some(ca.clone()),
                timeout: Duration::from_secs(3),
                ..Default::default()
            };
            deliver(
                &opt,
                &compose(
                    "sender@example.test",
                    "reader@example.test",
                    "TLS fixture",
                    "content",
                    None,
                )
                .unwrap(),
            )
            .unwrap();
            server.join().unwrap();
        }
    }
}
