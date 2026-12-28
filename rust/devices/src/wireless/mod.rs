//! calibre SmartDevice protocol version 1. TCP carries control frames and book
//! streams. UDP discovery and DNS-SD advertise the same listening port.
mod cache;
mod path;
pub use path::upload as upload_path;
mod peer;
pub mod preferences;
mod sync;
use crate::{DeviceBook, TransferBook};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use peer::Peer;
use std::{
    io,
    net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream, UdpSocket},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

/// Returns how many books were already sent before a partial batch refusal.
pub fn partial_sent(err: &io::Error) -> usize {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<peer::TransferRefused>())
        .filter(|r| r.partial)
        .map_or(0, |r| r.sent)
}

#[derive(Default, Clone, Debug)]
pub struct LibraryIdentity {
    pub name: String,
    pub uuid: String,
    pub root: Option<PathBuf>,
    pub custom_fields: serde_json::Map<String, serde_json::Value>,
}

pub struct Options {
    pub bind: Ipv4Addr,
    pub port: u16,
    pub password: String,
    pub library: LibraryIdentity,
}

#[derive(Clone, Debug)]
pub enum Event {
    Connected {
        name: String,
        formats: Vec<String>,
        books: Vec<DeviceBook>,
    },
    Books(Vec<DeviceBook>),
    Synchronized {
        changed: bool,
        marks: Option<Vec<i64>>,
        future: Vec<String>,
        transfer_error: Option<String>,
    },
    Disconnected(String),
}

enum Operation {
    Storage(SyncSender<(u64, u64)>),
    Refresh,
    SendBatch(Vec<TransferBook>),
    UpdateMetadata(TransferBook),
    RenameDevice(String),
    Download(String, PathBuf),
    Delete(String),
    Eject,
}
struct Request {
    operation: Operation,
    reply: SyncSender<io::Result<()>>,
}

#[derive(Clone)]
pub struct Connection(Sender<Request>);
impl Connection {
    fn run(&self, operation: Operation) -> io::Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0
            .send(Request {
                operation,
                reply: tx,
            })
            .map_err(|_| io::Error::other("Wireless service stopped"))?;
        rx.recv()
            .map_err(|_| io::Error::other("Wireless connection ended"))?
    }
    fn try_eject(&self, timeout: Duration) -> io::Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.0
            .send(Request {
                operation: Operation::Eject,
                reply: tx,
            })
            .map_err(|_| io::Error::other("Wireless service stopped"))?;
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(io::Error::new(io::ErrorKind::TimedOut, "Eject timed out"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("Wireless connection ended"))
            }
        }
    }
    /// Query total and free bytes on demand. Older clients may lack TOTAL_SPACE.
    pub fn storage(&self) -> io::Result<(u64, u64)> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.run(Operation::Storage(tx))?;
        rx.recv()
            .map_err(|_| io::Error::other("Wireless storage information unavailable"))
    }
    pub fn refresh(&self) -> io::Result<()> {
        self.run(Operation::Refresh)
    }
    pub fn send(&self, book: TransferBook) -> io::Result<()> {
        self.run(Operation::SendBatch(vec![book]))
    }
    pub fn send_batch(&self, books: Vec<TransferBook>) -> io::Result<()> {
        self.run(Operation::SendBatch(books))
    }
    pub fn update_metadata(&self, book: TransferBook) -> io::Result<()> {
        self.run(Operation::UpdateMetadata(book))
    }
    pub fn rename_device(&self, name: String) -> io::Result<()> {
        self.run(Operation::RenameDevice(name))
    }
    pub fn download(&self, path: String, output: PathBuf) -> io::Result<()> {
        self.run(Operation::Download(path, output))
    }
    pub fn delete(&self, path: String) -> io::Result<()> {
        self.run(Operation::Delete(path))
    }
    pub fn eject(&self) -> io::Result<()> {
        self.run(Operation::Eject)
    }
}

pub struct Wireless {
    pub port: u16,
    pub addresses: Vec<Ipv4Addr>,
    pub udp_port: Option<u16>,
    pub advertisement_warning: Option<String>,
    pub events: Receiver<Event>,
    pub connection: Connection,
    stop: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    active: Arc<Mutex<Option<TcpStream>>>,
    daemon: Option<(ServiceDaemon, String)>,
    worker: Option<thread::JoinHandle<()>>,
}

struct BusyGuard<'a>(&'a AtomicBool);
impl<'a> BusyGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn mdns(host: &str, options: &Options, port: u16) -> io::Result<(ServiceDaemon, String)> {
    let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
    let service = (|| {
        daemon.set_service_name_len_max(24)?;
        let suffix = format!(" port {port})");
        let prefix = format!("calibre smart device client (on {host}");
        let instance = format!(
            "{}{suffix}",
            &prefix[..prefix.floor_char_boundary((63 - suffix.len()).min(prefix.len()))]
        );
        let hostlabel: String = host
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(60)
            .collect();
        let hostlabel = hostlabel.trim_matches('-');
        let hostname = format!(
            "{}.local.",
            if hostlabel.is_empty() {
                "calibre"
            } else {
                &hostlabel
            }
        );
        let mut info = ServiceInfo::new(
            "_calibresmartdeviceapp._tcp.local.",
            &instance,
            &hostname,
            if options.bind.is_unspecified() {
                String::new()
            } else {
                options.bind.to_string()
            },
            port,
            None,
        )?;
        if options.bind.is_unspecified() {
            info = info.enable_addr_auto();
            info.set_interfaces(vec![IfKind::IPv4]);
        } else {
            daemon.disable_interface(IfKind::All)?;
            let interface = IfKind::Addr(options.bind.into());
            daemon.enable_interface(interface.clone())?;
            info.set_interfaces(vec![interface]);
        }
        let name = info.get_fullname().to_owned();
        daemon.register(info)?;
        Ok::<_, mdns_sd::Error>(name)
    })();
    match service {
        Ok(name) => Ok((daemon, name)),
        Err(e) => {
            let _ = daemon.shutdown();
            Err(io::Error::other(e))
        }
    }
}

// Port zero means automatic in the SmartDevice preferences. A fixed
// port must fail visibly if another service already owns it.
// Windows returns `PermissionDenied` (WSAEACCES / 10013) when a port falls inside
// a Hyper-V / WinNAT excluded range, so automatic selection retries those too and
// falls back to OS-assigned port 0 if every sampled candidate is unavailable.
fn bind_auto_with<T>(mut try_bind: impl FnMut(u16) -> io::Result<T>) -> io::Result<T> {
    let mut candidate = 9090;
    for _ in 0..100 {
        match try_bind(candidate) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                candidate = fastrand::u16(8192..=65525);
            }
            result => return result,
        }
    }
    try_bind(0)
}

fn bind_listener(bind: Ipv4Addr, port: u16) -> io::Result<TcpListener> {
    if port != 0 {
        return TcpListener::bind(SocketAddrV4::new(bind, port));
    }
    bind_auto_with(|candidate| TcpListener::bind(SocketAddrV4::new(bind, candidate)))
}

impl Wireless {
    pub fn start(options: Options, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Self> {
        let listener = bind_listener(options.bind, options.port)?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let hostname = hostname::get().unwrap_or_default();
        let host = hostname
            .to_string_lossy()
            .split('.')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("calibre")
            .to_owned();
        let advertise = mdns(&host, &options, port);
        let udp = [54982, 48123, 39001, 44044, 59678]
            .iter()
            .find_map(|p| UdpSocket::bind((options.bind, *p)).ok());
        let udp_port = udp
            .as_ref()
            .and_then(|s| s.local_addr().ok())
            .map(|a| a.port());
        let mut warnings = Vec::new();
        let daemon = match advertise {
            Ok(d) => Some(d),
            Err(e) => {
                warnings.push(format!("Bonjour unavailable: {e}"));
                None
            }
        };
        if udp.is_none() {
            warnings.push("UDP discovery ports are in use".into());
        }
        crate::diag::record(
            "wireless",
            "listen_ok",
            format_args!(
                "bind={} port={port} udp_port={udp_port:?} mdns={} password_set={} warnings={}",
                options.bind,
                daemon.is_some(),
                !options.password.is_empty(),
                warnings.len(),
            ),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let busy = Arc::new(AtomicBool::new(false));
        let active = Arc::new(Mutex::new(None));
        let (request, rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let stopped = stop.clone();
        let in_flight = busy.clone();
        let socket = active.clone();
        let addresses = if options.bind.is_unspecified() {
            let mut ips: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
                .unwrap_or_default()
                .iter()
                .filter_map(|i| match i.ip() {
                    std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
                        Some(ip)
                    }
                    _ => None,
                })
                .collect();
            let mut seen = std::collections::HashSet::new();
            ips.retain(|ip| seen.insert(*ip));
            // Prefer routable LAN addresses over link-local (169.254.x.x) APIPA addresses.
            ips.sort_by_key(|ip| ip.is_link_local());
            ips
        } else {
            vec![options.bind]
        };
        let worker = thread::spawn(move || {
            let discovery = udp.map(|s| {
                let stop = stopped.clone();
                let content_port = preferences::content_server_port();
                let message =
                    format!("calibre wireless device client (on {host});{content_port},{port}");
                thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
                    let mut packet = [0u8; 512];
                    while !stop.load(Ordering::Acquire) {
                        if let Ok((_, remote)) = s.recv_from(&mut packet) {
                            let _ = s.send_to(message.as_bytes(), remote);
                        }
                    }
                })
            });
            let report = |ev| {
                let _ = events.send(ev);
                wake();
            };
            let mut peer: Option<Peer> = None;
            let mut attempts = std::collections::HashMap::new();
            let mut cache = cache::BookCache::default();
            let mut heartbeat = Instant::now();
            let mut last_activity = Instant::now();
            while !stopped.load(Ordering::Acquire) {
                if let Ok((mut incoming, remote)) = listener.accept() {
                    if let Some(p) = &peer {
                        crate::diag::record(
                            "wireless",
                            "reject_busy",
                            format_args!(
                                "remote={} active={}",
                                remote.ip(),
                                crate::diag::quote(&p.name),
                            ),
                        );
                        use std::io::Write;
                        let bytes = serde_json::to_vec(&(
                            18,
                            serde_json::json!({"otherDevice":p.gui_name()}),
                        ))
                        .unwrap_or_default();
                        let _ = incoming.set_nonblocking(false);
                        let _ = incoming.set_write_timeout(Some(Duration::from_secs(1)));
                        let _ = write!(incoming, "{}", bytes.len())
                            .and_then(|()| incoming.write_all(&bytes));
                    } else if attempts.get(&remote.ip()).copied().unwrap_or(0) >= 5 {
                        crate::diag::record(
                            "wireless",
                            "reject_rate_limit",
                            format_args!("remote={}", remote.ip()),
                        );
                        report(Event::Disconnected(format!(
                            "Too many connection attempts from {}. Restart wireless sharing to try again.",
                            remote.ip()
                        )));
                    } else {
                        *attempts.entry(remote.ip()).or_insert(0) += 1;
                        *socket.lock().unwrap_or_else(|e| e.into_inner()) =
                            incoming.try_clone().ok();
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        let _busy = BusyGuard::acquire(&in_flight);
                        match Peer::open(
                            incoming,
                            &options.library,
                            &options.password,
                            stopped.clone(),
                        ) {
                            Ok(mut p) => {
                                attempts.remove(&remote.ip());
                                match p.books(&mut cache) {
                                    Ok(books) => {
                                        let name = p.name.clone();
                                        let formats = p.formats.clone();
                                        let sync_event = p.sync.event.take();
                                        crate::diag::record(
                                            "wireless",
                                            "peer_connect_ok",
                                            format_args!(
                                                "remote={} reader={} books={}",
                                                remote.ip(),
                                                crate::diag::quote(&name),
                                                books.len(),
                                            ),
                                        );
                                        peer = Some(p);
                                        heartbeat = Instant::now();
                                        last_activity = Instant::now();
                                        // Release busy before notifying the caller so an immediate
                                        // Wireless::drop() after Connected still sends graceful eject.
                                        drop(_busy);
                                        report(Event::Connected {
                                            name,
                                            formats,
                                            books,
                                        });
                                        if let Some(event) = sync_event {
                                            report(event);
                                        }
                                    }
                                    Err(e) => {
                                        crate::diag::record(
                                            "wireless",
                                            "peer_connect_err",
                                            format_args!(
                                                "remote={} stage=books err={}",
                                                remote.ip(),
                                                crate::diag::quote(&e.to_string()),
                                            ),
                                        );
                                        let sync_event = p.sync.event.take();
                                        socket.lock().unwrap_or_else(|e| e.into_inner()).take();
                                        drop(_busy);
                                        if let Some(event) = sync_event {
                                            report(event);
                                        }
                                        report(Event::Disconnected(e.to_string()));
                                    }
                                }
                            }
                            Err(e) => {
                                crate::diag::record(
                                    "wireless",
                                    "peer_connect_err",
                                    format_args!(
                                        "remote={} stage=handshake err={}",
                                        remote.ip(),
                                        crate::diag::quote(&e.to_string()),
                                    ),
                                );
                                socket.lock().unwrap_or_else(|e| e.into_inner()).take();
                                report(Event::Disconnected(e.to_string()));
                            }
                        }
                    }
                }
                match rx.recv_timeout(Duration::from_millis(65)) {
                    Ok(Request { operation, reply }) => {
                        let Some(p) = peer.as_mut() else {
                            let _ =
                                reply.send(Err(io::Error::other("No wireless reader connected")));
                            continue;
                        };
                        let _busy = BusyGuard::acquire(&in_flight);
                        let mut eject = false;
                        let op_name = match &operation {
                            Operation::Storage(_) => "storage",
                            Operation::Refresh => "refresh",
                            Operation::SendBatch(_) => "send_batch",
                            Operation::UpdateMetadata(_) => "update_metadata",
                            Operation::RenameDevice(_) => "rename_device",
                            Operation::Download(_, _) => "download",
                            Operation::Delete(_) => "delete",
                            Operation::Eject => "eject",
                        };
                        let result = match operation {
                            Operation::Storage(tx) => p.storage().map(|space| {
                                let _ = tx.send(space);
                            }),
                            Operation::Refresh => {
                                p.books(&mut cache).map(|books| report(Event::Books(books)))
                            }
                            Operation::SendBatch(books) => {
                                match p.upload_batch(books, &mut cache) {
                                    Ok(books) => {
                                        report(Event::Books(books));
                                        Ok(())
                                    }
                                    Err(e) => {
                                        if e.get_ref()
                                            .and_then(|inner| {
                                                inner.downcast_ref::<peer::TransferRefused>()
                                            })
                                            .is_some_and(|r| r.partial)
                                        {
                                            report(Event::Books(cache.device_books()));
                                        }
                                        Err(e)
                                    }
                                }
                            }
                            Operation::UpdateMetadata(book) => {
                                match p.update_metadata(&book, &mut cache) {
                                    Ok(None) => {
                                        drop(_busy);
                                        let _ = reply.send(Err(io::Error::other(
                                            "The selected library book is not on this reader",
                                        )));
                                        continue;
                                    }
                                    Ok(Some(books)) => {
                                        report(Event::Books(books));
                                        Ok(())
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                            Operation::RenameDevice(name) => p.rename_device(&name),
                            Operation::Download(path, to) => {
                                let wire_path = cache
                                    .get(&path)
                                    .and_then(|e| e["lpath"].as_str())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&path);
                                p.download(wire_path, &to)
                            }
                            Operation::Delete(path) => p
                                .delete(&path, &mut cache)
                                .map(|books| report(Event::Books(books))),
                            Operation::Eject => {
                                p.eject();
                                eject = true;
                                Ok(())
                            }
                        };
                        if let Some(event) = p.sync.event.take() {
                            report(event);
                        }
                        if op_name != "storage" {
                            match &result {
                                Ok(()) => crate::diag::record(
                                    "wireless",
                                    "op_ok",
                                    format_args!(
                                        "op={op_name} reader={}",
                                        crate::diag::quote(&p.name),
                                    ),
                                ),
                                Err(err) => crate::diag::record(
                                    "wireless",
                                    "op_err",
                                    format_args!(
                                        "op={op_name} reader={} err={}",
                                        crate::diag::quote(&p.name),
                                        crate::diag::quote(&err.to_string()),
                                    ),
                                ),
                            }
                        }
                        if eject
                            || result.as_ref().is_err_and(|e| {
                                !e.get_ref()
                                    .is_some_and(|inner| inner.is::<peer::TransferRefused>())
                            })
                        {
                            let reason = result
                                .as_ref()
                                .err()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "Reader ejected".into());
                            crate::diag::record(
                                "wireless",
                                "peer_disconnect",
                                format_args!("reason={}", crate::diag::quote(&reason)),
                            );
                            if let Some(stream) =
                                socket.lock().unwrap_or_else(|e| e.into_inner()).take()
                            {
                                let _ = stream.shutdown(Shutdown::Both);
                            }
                            peer = None;
                            report(Event::Disconnected(reason));
                        }
                        heartbeat = Instant::now();
                        last_activity = Instant::now();
                        drop(_busy);
                        let _ = reply.send(result);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Some(p) = &mut peer
                    && let Some(timeout_secs) = p.auto_disconnect_secs
                    && last_activity.elapsed() >= Duration::from_secs(timeout_secs)
                {
                    let _busy = BusyGuard::acquire(&in_flight);
                    p.eject();
                    if let Some(stream) = socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    peer = None;
                    report(Event::Disconnected(
                        "Auto-disconnected after idle timeout".into(),
                    ));
                    heartbeat = Instant::now();
                } else if heartbeat.elapsed() >= Duration::from_secs(5) {
                    if let Some(p) = &mut peer {
                        let _busy = BusyGuard::acquire(&in_flight);
                        if let Err(e) = p.keepalive() {
                            socket.lock().unwrap_or_else(|e| e.into_inner()).take();
                            peer = None;
                            report(Event::Disconnected(e.to_string()));
                        }
                    }
                    heartbeat = Instant::now();
                }
            }
            stopped.store(true, Ordering::Release);
            if let Some(worker) = discovery {
                let _ = worker.join();
            }
        });
        Ok(Self {
            port,
            addresses,
            udp_port,
            advertisement_warning: (!warnings.is_empty()).then(|| warnings.join(". ")),
            events: event_rx,
            connection: Connection(request),
            stop,
            busy,
            active,
            daemon,
            worker: Some(worker),
        })
    }
}

impl Drop for Wireless {
    fn drop(&mut self) {
        // Send a graceful eject only when the worker is idle (not blocked mid-frame
        // on a stalled client), with a short cap so shutdown never stalls for 45s.
        if !self.busy.load(Ordering::Acquire) {
            let _ = self.connection.try_eject(Duration::from_millis(800));
        }
        self.stop.store(true, Ordering::Release);
        if let Some(s) = self
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some((daemon, name)) = self.daemon.take() {
            let _ = daemon.unregister(&name);
            let _ = daemon.shutdown();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_port_falls_back_while_fixed_port_reports_a_conflict() {
        let ip = Ipv4Addr::LOCALHOST;
        let busy = TcpListener::bind((ip, 0)).unwrap();
        let fixed_port = busy.local_addr().unwrap().port();
        assert_eq!(
            bind_listener(ip, fixed_port).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );

        let _busy_default = TcpListener::bind((ip, 9090)).ok();
        let listener = bind_listener(ip, 0).unwrap();
        let port = listener.local_addr().unwrap().port();
        if _busy_default.is_some() {
            assert_ne!(port, 9090);
        }
        assert_ne!(port, 0);

        // Retries on both AddrInUse and Windows-style PermissionDenied (WSAEACCES),
        // and falls back to OS-assigned port 0 if all sampled candidates are blocked.
        let mut seen = Vec::new();
        let picked = bind_auto_with(|p| {
            seen.push(p);
            match seen.len() {
                1 => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                2 => Err(io::Error::from(io::ErrorKind::AddrInUse)),
                _ => Ok(p),
            }
        })
        .unwrap();
        assert_eq!(seen[0], 9090);
        assert_eq!(seen.len(), 3);
        assert_eq!(picked, seen[2]);

        let fallback = bind_auto_with(|p| {
            if p == 0 {
                Ok(42424)
            } else {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
        })
        .unwrap();
        assert_eq!(fallback, 42424);
    }

    #[test]
    fn stop_interrupts_a_partial_handshake_without_socket_shutdown() {
        use std::io::{Read, Write};

        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity::default(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, service.port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.read_exact(&mut [0]).unwrap();
        client.write_all(b"6[0,").unwrap();
        // A slow, fragmented reply must survive a polling interval.
        assert!(matches!(
            service.events.recv_timeout(Duration::from_millis(750)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        // Model a pending Windows read that wasn't woken by shutdown on the cloned socket.
        service.stop.store(true, Ordering::Release);
        let result = service.events.recv_timeout(Duration::from_secs(2));
        drop(client);
        assert!(matches!(result, Ok(Event::Disconnected(_))), "{result:?}");
    }

    #[test]
    fn drop_does_not_stall_on_blocked_peer_and_gracefully_ejects_idle_peer() {
        use std::io::{BufRead, BufReader, Read, Write};

        // 1. Stalled client mid-handshake (blocks Peer::open on 45s read timeout):
        //    Wireless::drop must abort promptly instead of waiting 45s.
        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity::default(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let mut stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, service.port)).unwrap();
        stalled
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // Wait until the worker accepts and writes GET_INITIALIZATION_INFO (now blocked reading reply).
        let mut first = [0u8; 1];
        stalled.read_exact(&mut first).unwrap();
        let started = Instant::now();
        drop(service);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "Wireless::drop stalled for {:?}",
            started.elapsed()
        );
        drop(stalled);

        // 2. Idle connected client: Wireless::drop sends graceful NOOP {"ejecting": true}.
        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity::default(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let port = service.port;
        let client_handle = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let read_frame = |r: &mut BufReader<TcpStream>| -> (u8, serde_json::Value) {
                let mut prefix = Vec::new();
                loop {
                    let b = r.fill_buf().unwrap()[0];
                    if b == b'[' {
                        break;
                    }
                    prefix.push(b);
                    r.consume(1);
                }
                let len: usize = std::str::from_utf8(&prefix).unwrap().parse().unwrap();
                let mut buf = vec![0u8; len];
                r.read_exact(&mut buf).unwrap();
                serde_json::from_slice(&buf).unwrap()
            };
            let write_ok = |s: &mut TcpStream, body: serde_json::Value| {
                let bytes = serde_json::to_vec(&(0u8, body)).unwrap();
                write!(s, "{}", bytes.len()).unwrap();
                s.write_all(&bytes).unwrap();
                s.flush().unwrap();
            };
            assert_eq!(read_frame(&mut reader).0, 9);
            write_ok(
                reader.get_mut(),
                serde_json::json!({
                    "versionOK": true, "canStreamBooks": true, "canStreamMetadata": true,
                    "canReceiveBookBinary": true, "canDeleteMultipleBooks": true,
                    "maxBookContentPacketLen": 4096, "deviceName": "Idle", "acceptedExtensions": ["epub"]
                }),
            );
            assert_eq!(read_frame(&mut reader).0, 3);
            write_ok(reader.get_mut(), serde_json::json!({"device_info": {}}));
            assert_eq!(read_frame(&mut reader).0, 1);
            write_ok(reader.get_mut(), serde_json::json!({}));
            assert_eq!(read_frame(&mut reader).0, 6);
            write_ok(reader.get_mut(), serde_json::json!({"count": 0}));
            // Closing SEND_BOOKLISTS (opcode 7) terminates inventory exchange even without library root.
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(body["count"], 0);
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 12);
            write_ok(reader.get_mut(), serde_json::json!({}));
            // Wait for graceful eject NOOP when Wireless drops.
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 12);
            assert_eq!(body["ejecting"], true);
            write_ok(reader.get_mut(), serde_json::json!({}));
        });
        assert!(matches!(
            service.events.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Connected { .. })
        ));
        drop(service);
        client_handle.join().unwrap();
    }

    #[test]
    fn rename_device_sends_opcode_2_updates_name_and_handles_rejection() {
        use std::io::{BufRead, BufReader, Read, Write};

        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity::default(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let port = service.port;
        let read_frame = |r: &mut BufReader<TcpStream>| -> (u8, serde_json::Value) {
            let mut prefix = Vec::new();
            loop {
                let b = r.fill_buf().unwrap()[0];
                if b == b'[' {
                    break;
                }
                prefix.push(b);
                r.consume(1);
            }
            let len: usize = std::str::from_utf8(&prefix).unwrap().parse().unwrap();
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).unwrap();
            serde_json::from_slice(&buf).unwrap()
        };
        let client_handle = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let write_frame = |s: &mut TcpStream, code: u8, body: serde_json::Value| {
                let bytes = serde_json::to_vec(&(code, body)).unwrap();
                write!(s, "{}", bytes.len()).unwrap();
                s.write_all(&bytes).unwrap();
                s.flush().unwrap();
            };
            assert_eq!(read_frame(&mut reader).0, 9);
            write_frame(
                reader.get_mut(),
                0,
                serde_json::json!({
                    "versionOK": true, "canStreamBooks": true, "canStreamMetadata": true,
                    "canReceiveBookBinary": true, "canDeleteMultipleBooks": true,
                    "maxBookContentPacketLen": 4096, "deviceName": "Initial Reader",
                    "acceptedExtensions": ["epub"]
                }),
            );
            assert_eq!(read_frame(&mut reader).0, 3);
            write_frame(reader.get_mut(), 0, serde_json::json!({"device_info": {}}));
            assert_eq!(read_frame(&mut reader).0, 1);
            write_frame(reader.get_mut(), 0, serde_json::json!({}));
            assert_eq!(read_frame(&mut reader).0, 6);
            write_frame(reader.get_mut(), 0, serde_json::json!({"count": 0}));
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(body["count"], 0);
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 12);
            write_frame(reader.get_mut(), 0, serde_json::json!({}));

            // 1. Accepted SET_CALIBRE_DEVICE_NAME (opcode 2)
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 2);
            assert_eq!(
                body,
                serde_json::json!({"location_code": "main", "name": "Bedroom Kobo"})
            );
            write_frame(reader.get_mut(), 0, serde_json::json!({}));

            // 2. Rejected SET_CALIBRE_DEVICE_NAME must keep the session synchronized
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 2);
            assert_eq!(
                body,
                serde_json::json!({"location_code": "main", "name": "Rejected Name"})
            );
            write_frame(
                reader.get_mut(),
                20,
                serde_json::json!({"message": "Rename unsupported"}),
            );

            // 3. Eject still succeeds cleanly on the same connection
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 12);
            assert_eq!(body["ejecting"], true);
            write_frame(reader.get_mut(), 0, serde_json::json!({}));
        });

        assert!(matches!(
            service.events.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Connected { .. })
        ));
        // Empty/whitespace name fails locally without touching the wire.
        assert_eq!(
            service
                .connection
                .rename_device("   ".into())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        // Valid rename updates peer name cleanly.
        service
            .connection
            .rename_device("  Bedroom Kobo  ".into())
            .unwrap();
        // A second connecting peer sees CALIBRE_BUSY with the renamed device name.
        let busy_stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        busy_stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut busy_reader = BufReader::new(busy_stream);
        let (busy_op, busy_body) = read_frame(&mut busy_reader);
        assert_eq!(busy_op, 18);
        assert_eq!(busy_body["otherDevice"], "Wireless device: Bedroom Kobo");
        drop(busy_reader);

        // Peer rejection returns Err without disconnecting the active session.
        let rej = service
            .connection
            .rename_device("Rejected Name".into())
            .unwrap_err();
        assert!(rej.to_string().contains("Rename unsupported"), "{rej}");
        service.connection.eject().unwrap();
        client_handle.join().unwrap();
    }

    #[test]
    fn download_resolves_wire_lpath_from_cache_for_backslash_peers() {
        use std::io::{BufRead, BufReader, Read, Write};

        let service = Wireless::start(
            Options {
                bind: Ipv4Addr::LOCALHOST,
                port: 0,
                password: String::new(),
                library: LibraryIdentity::default(),
            },
            Arc::new(|| {}),
        )
        .unwrap();
        let port = service.port;
        let client_handle = thread::spawn(move || {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let read_frame = |r: &mut BufReader<TcpStream>| -> (u8, serde_json::Value) {
                let mut prefix = Vec::new();
                loop {
                    let b = r.fill_buf().unwrap()[0];
                    if b == b'[' {
                        break;
                    }
                    prefix.push(b);
                    r.consume(1);
                }
                let len: usize = std::str::from_utf8(&prefix).unwrap().parse().unwrap();
                let mut buf = vec![0u8; len];
                r.read_exact(&mut buf).unwrap();
                serde_json::from_slice(&buf).unwrap()
            };
            let write_ok = |s: &mut TcpStream, body: serde_json::Value| {
                let bytes = serde_json::to_vec(&(0u8, body)).unwrap();
                write!(s, "{}", bytes.len()).unwrap();
                s.write_all(&bytes).unwrap();
                s.flush().unwrap();
            };
            assert_eq!(read_frame(&mut reader).0, 9);
            write_ok(
                reader.get_mut(),
                serde_json::json!({
                    "versionOK": true, "canStreamBooks": true, "canStreamMetadata": true,
                    "canReceiveBookBinary": true, "canDeleteMultipleBooks": true,
                    "maxBookContentPacketLen": 4096, "deviceName": "ExactPath",
                    "acceptedExtensions": ["epub"]
                }),
            );
            assert_eq!(read_frame(&mut reader).0, 3);
            write_ok(reader.get_mut(), serde_json::json!({"device_info": {}}));
            assert_eq!(read_frame(&mut reader).0, 1);
            write_ok(reader.get_mut(), serde_json::json!({}));
            assert_eq!(read_frame(&mut reader).0, 6);
            write_ok(reader.get_mut(), serde_json::json!({"count": 1}));
            write_ok(
                reader.get_mut(),
                serde_json::json!({
                    "lpath": r"Author\Dune.epub",
                    "title": "Dune",
                    "authors": ["Frank Herbert"],
                    "uuid": "u-dune"
                }),
            );
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(body["count"], 0);
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 12);
            write_ok(reader.get_mut(), serde_json::json!({}));

            // 1. Cached book: opcode 14 must carry the peer's exact wire lpath (backslashes).
            let (op, req) = read_frame(&mut reader);
            assert_eq!(op, 14);
            assert_eq!(req["lpath"], r"Author\Dune.epub");
            write_ok(reader.get_mut(), serde_json::json!({"fileLength": 9}));
            reader.get_mut().write_all(b"DUNE-EPUB").unwrap();
            reader.get_mut().flush().unwrap();

            // 2. Uncached fallback path: opcode 14 passes the requested path through.
            let (op, req) = read_frame(&mut reader);
            assert_eq!(op, 14);
            assert_eq!(req["lpath"], "Other/Fallback.epub");
            write_ok(reader.get_mut(), serde_json::json!({"fileLength": 8}));
            reader.get_mut().write_all(b"FALLBACK").unwrap();
            reader.get_mut().flush().unwrap();

            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 12);
            assert_eq!(body["ejecting"], true);
            write_ok(reader.get_mut(), serde_json::json!({}));
        });

        let books = match service.events.recv_timeout(Duration::from_secs(5)) {
            Ok(Event::Connected { books, .. }) => books,
            other => panic!("expected Connected event, got {other:?}"),
        };
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].path, "Author/Dune.epub");

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dune.epub");
        service
            .connection
            .download(books[0].path.clone(), dest.clone())
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"DUNE-EPUB");

        let fallback = tmp.path().join("fallback.epub");
        service
            .connection
            .download("Other/Fallback.epub".into(), fallback.clone())
            .unwrap();
        assert_eq!(std::fs::read(&fallback).unwrap(), b"FALLBACK");

        service.connection.eject().unwrap();
        client_handle.join().unwrap();
    }
}
