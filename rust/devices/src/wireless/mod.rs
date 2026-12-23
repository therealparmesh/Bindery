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
    Send(TransferBook),
    SendBatch(Vec<TransferBook>),
    UpdateMetadata(TransferBook),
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
        self.run(Operation::Send(book))
    }
    pub fn send_batch(&self, books: Vec<TransferBook>) -> io::Result<()> {
        self.run(Operation::SendBatch(books))
    }
    pub fn update_metadata(&self, book: TransferBook) -> io::Result<()> {
        self.run(Operation::UpdateMetadata(book))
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
    active: Arc<Mutex<Option<TcpStream>>>,
    daemon: Option<(ServiceDaemon, String)>,
    worker: Option<thread::JoinHandle<()>>,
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
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(Mutex::new(None));
        let (request, rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let stopped = stop.clone();
        let socket = active.clone();
        let addresses = if options.bind.is_unspecified() {
            if_addrs::get_if_addrs()
                .unwrap_or_default()
                .iter()
                .filter_map(|i| match i.ip() {
                    std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
                    _ => None,
                })
                .collect()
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
                    let mut packet = [0u8; 100];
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
                        match Peer::open(incoming, &options.library, &options.password) {
                            Ok(mut p) => {
                                attempts.remove(&remote.ip());
                                match p.books(&mut cache) {
                                    Ok(books) => {
                                        report(Event::Connected {
                                            name: p.name.clone(),
                                            formats: p.formats.clone(),
                                            books,
                                        });
                                        if let Some(event) = p.sync.event.take() {
                                            report(event);
                                        }
                                        peer = Some(p);
                                        heartbeat = Instant::now();
                                        last_activity = Instant::now();
                                    }
                                    Err(e) => {
                                        if let Some(event) = p.sync.event.take() {
                                            report(event);
                                        }
                                        socket.lock().unwrap_or_else(|e| e.into_inner()).take();
                                        report(Event::Disconnected(e.to_string()));
                                    }
                                }
                            }
                            Err(e) => {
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
                        let mut eject = false;
                        let result = match operation {
                            Operation::Storage(tx) => p.storage().map(|space| {
                                let _ = tx.send(space);
                            }),
                            Operation::Refresh => {
                                p.books(&mut cache).map(|books| report(Event::Books(books)))
                            }
                            Operation::Send(book) => p
                                .upload(book, &mut cache)
                                .map(|books| report(Event::Books(books))),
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
                            Operation::Download(path, to) => p.download(&path, &to),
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
                        if eject
                            || result.as_ref().is_err_and(|e| {
                                !e.get_ref()
                                    .is_some_and(|inner| inner.is::<peer::TransferRefused>())
                            })
                        {
                            if let Some(stream) =
                                socket.lock().unwrap_or_else(|e| e.into_inner()).take()
                            {
                                let _ = stream.shutdown(Shutdown::Both);
                            }
                            peer = None;
                            report(Event::Disconnected(
                                result
                                    .as_ref()
                                    .err()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "Reader ejected".into()),
                            ));
                        }
                        let _ = reply.send(result);
                        heartbeat = Instant::now();
                        last_activity = Instant::now();
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if let Some(p) = &mut peer
                    && let Some(timeout_secs) = p.auto_disconnect_secs
                    && last_activity.elapsed() >= Duration::from_secs(timeout_secs)
                {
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
                    if let Some(p) = &mut peer
                        && let Err(e) = p.keepalive()
                    {
                        socket.lock().unwrap_or_else(|e| e.into_inner()).take();
                        peer = None;
                        report(Event::Disconnected(e.to_string()));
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
            active,
            daemon,
            worker: Some(worker),
        })
    }
}

impl Drop for Wireless {
    fn drop(&mut self) {
        let _ = self.connection.eject();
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
        assert_ne!(port, 9090);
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
}
