use super::{LibraryIdentity, cache::BookCache};
use crate::{DeviceBook, EXTENSIONS, TransferBook, folder};
use base64::Engine;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

#[derive(Debug)]
struct PeerRejected(String);
impl std::fmt::Display for PeerRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PeerRejected {}

// Local failures and complete refusals can leave the connection ready for another request.
#[derive(Debug)]
pub(super) struct TransferRefused {
    message: String,
    pub(super) partial: bool,
    pub(super) sent: usize,
}
impl TransferRefused {
    fn new(message: String) -> Self {
        Self {
            message,
            partial: false,
            sent: 0,
        }
    }
    fn partial(message: String, sent: usize) -> Self {
        Self {
            message,
            partial: true,
            sent,
        }
    }
    fn wrap(err: io::Error) -> io::Error {
        if err.get_ref().is_some_and(|inner| inner.is::<Self>()) {
            return err;
        }
        io::Error::new(err.kind(), Self::new(err.to_string()))
    }
}
impl std::fmt::Display for TransferRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TransferRefused {}
const MAX_FRAME: usize = 32 * 1024 * 1024;

// A reader can change the destination in its SEND_BOOK acknowledgement.
// Track staged and acknowledged names until each upload completes, then
// release redirected source paths and keep the final destination reserved.
#[derive(Default)]
struct UploadTargets(std::collections::HashMap<unicase::UniCase<String>, (String, Option<String>)>);

impl UploadTargets {
    fn from_inventory<'a>(books: impl Iterator<Item = &'a Value>) -> Self {
        let mut targets = Self::default();
        for book in books {
            if let Some(path) = book["lpath"].as_str() {
                let cache_key = crate::normalize_lpath(path);
                let key = cache_key.trim_start_matches('/');
                if !key.is_empty() {
                    targets
                        .0
                        .entry(unicase::UniCase::new(key.to_owned()))
                        .and_modify(|(_, uuid)| *uuid = None)
                        .or_insert_with(|| (cache_key, book["uuid"].as_str().map(str::to_owned)));
                }
            }
        }
        targets
    }

    fn normalize(path: &str) -> io::Result<String> {
        let normalized = crate::normalize_lpath(path);
        let normalized = normalized.trim_start_matches('/');
        if normalized.is_empty()
            || normalized
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The reader returned an invalid book path.",
            ));
        }
        Ok(normalized.to_owned())
    }

    fn reserve(&mut self, path: &str, incoming: Option<&str>) -> io::Result<()> {
        let normalized = Self::normalize(path)?;
        let key = unicase::UniCase::new(normalized.clone());
        if let Some((_, existing)) = self.0.get(&key) {
            crate::require_same_book(&normalized, incoming, existing.as_deref())?;
        }
        match self.0.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                entry.get_mut().1 = incoming.map(str::to_owned);
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert((normalized, incoming.map(str::to_owned)));
            }
        }
        Ok(())
    }

    // Reservations are case-insensitive, but the inventory uses the reader's exact spelling.
    fn acknowledge(&mut self, path: &str) -> Option<String> {
        let normalized = crate::normalize_lpath(path);
        let actual = unicase::UniCase::new(normalized.trim_start_matches('/').to_owned());
        let (_, (previous, uuid)) = self.0.remove_entry(&actual)?;
        self.0.insert(actual, (normalized, uuid));
        Some(previous)
    }

    fn release(&mut self, path: &str) -> Option<String> {
        let normalized = crate::normalize_lpath(path);
        let key = unicase::UniCase::new(normalized.trim_start_matches('/').to_owned());
        self.0.remove(&key).map(|(previous, _)| previous)
    }

    fn complete(&mut self, requested: &str, actual: &str) -> (Option<String>, Option<String>) {
        let norm_req = crate::normalize_lpath(requested);
        let norm_act = crate::normalize_lpath(actual);
        let released = if unicase::UniCase::new(norm_req.trim_start_matches('/'))
            != unicase::UniCase::new(norm_act.trim_start_matches('/'))
        {
            self.release(requested)
        } else {
            None
        };
        let previous = self.acknowledge(actual);
        (released, previous)
    }
}

struct StagedPayload {
    book_file: std::path::PathBuf,
    path: String,
    prepared: folder::PreparedBook,
    metadata: Value,
    size: u64,
}

fn stage_upload<T>(
    targets: &mut UploadTargets,
    total_bytes: &mut u64,
    skipped: &mut Vec<String>,
    tag: T,
    path: String,
    book: TransferBook,
    collections: Option<&Value>,
) -> io::Result<Option<(T, StagedPayload)>> {
    if let Err(e) = targets.reserve(&path, book.metadata["uuid"].as_str()) {
        skipped.push(e.to_string());
        return Ok(None);
    }
    let prepared = book
        .prepared_for("SMART_DEVICE_APP")
        .map_err(TransferRefused::wrap)?;
    let size = prepared
        .path
        .metadata()
        .map_err(TransferRefused::wrap)?
        .len();
    *total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
        io::Error::other(TransferRefused::new(
            "Wireless transfer batch is too large".into(),
        ))
    })?;
    // Keep unmodified library metadata for SmartDevice wire frames (plugboards
    // apply only to the embedded file copy in `prepared.path`).
    let mut metadata = book.template_metadata().into_owned();
    if let Some(shelves) = collections {
        metadata["device_collections"] = shelves.clone();
    }
    Ok(Some((
        tag,
        StagedPayload {
            book_file: book.file,
            path,
            prepared,
            metadata,
            size,
        },
    )))
}

fn finish_batch_errors(
    mut skipped: Vec<String>,
    mut refused: Option<io::Error>,
    sent_count: usize,
    report_partial: bool,
) -> io::Result<()> {
    if !skipped.is_empty() {
        if let Some(err) = refused {
            skipped.push(err.to_string());
        }
        refused = Some(io::Error::new(
            io::ErrorKind::AlreadyExists,
            TransferRefused::new(skipped.join("\n")),
        ));
    }
    if let Some(err) = refused {
        if report_partial && sent_count > 0 {
            return Err(io::Error::new(
                err.kind(),
                TransferRefused::partial(err.to_string(), sent_count),
            ));
        }
        return Err(err);
    }
    Ok(())
}

const SOCKET_POLL_SLICE: Duration = Duration::from_millis(500);

fn is_cancelled(stop: &AtomicBool, abort: Option<&AtomicBool>) -> bool {
    stop.load(Ordering::Acquire) || abort.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn write_all_interruptible(
    stream: &mut TcpStream,
    mut buf: &[u8],
    stop: &AtomicBool,
    abort: Option<&AtomicBool>,
    timeout: Duration,
) -> io::Result<()> {
    let started = Instant::now();
    let mut slice = timeout
        .min(SOCKET_POLL_SLICE)
        .max(Duration::from_millis(10));
    stream.set_write_timeout(Some(slice))?;
    while !buf.is_empty() {
        if is_cancelled(stop, abort) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Wireless service stopped",
            ));
        }
        match stream.write(buf) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "Wireless peer closed connection while writing",
                ));
            }
            Ok(n) => buf = &buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                if started.elapsed() >= timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Wireless write timed out",
                    ));
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(e);
                }
                let next_slice = remaining
                    .min(SOCKET_POLL_SLICE)
                    .max(Duration::from_millis(10));
                if next_slice != slice {
                    let _ = stream.set_write_timeout(Some(next_slice));
                    slice = next_slice;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// Shutdown on a cloned socket can leave a Windows read blocked. Poll below
// BufReader so timeouts never discard a partial frame or restart a download.
struct PeerInput {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
    abort: Option<Arc<AtomicBool>>,
    timeout: Duration,
    write_timeout: Duration,
}

impl PeerInput {
    fn new(stream: TcpStream, stop: Arc<AtomicBool>) -> io::Result<Self> {
        stream.set_read_timeout(Some(SOCKET_POLL_SLICE))?;
        stream.set_write_timeout(Some(SOCKET_POLL_SLICE))?;
        Ok(Self {
            stream,
            stop,
            abort: None,
            timeout: Duration::from_secs(45),
            write_timeout: Duration::from_secs(45),
        })
    }

    fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
        let slice = timeout
            .min(SOCKET_POLL_SLICE)
            .max(Duration::from_millis(10));
        let _ = self.stream.set_read_timeout(Some(slice));
    }

    fn set_write_timeout(&mut self, timeout: Duration) {
        self.write_timeout = timeout;
        let slice = timeout
            .min(SOCKET_POLL_SLICE)
            .max(Duration::from_millis(10));
        let _ = self.stream.set_write_timeout(Some(slice));
    }

    fn write_all_checked(&mut self, buf: &[u8]) -> io::Result<()> {
        write_all_interruptible(
            &mut self.stream,
            buf,
            &self.stop,
            self.abort.as_deref(),
            self.write_timeout,
        )
    }
}

impl Read for PeerInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let started = Instant::now();
        let mut slice = self
            .timeout
            .min(SOCKET_POLL_SLICE)
            .max(Duration::from_millis(10));
        let _ = self.stream.set_read_timeout(Some(slice));
        while !is_cancelled(&self.stop, self.abort.as_deref()) {
            let err = match self.stream.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) => e,
            };
            if err.kind() == io::ErrorKind::Interrupted {
                if started.elapsed() >= self.timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Wireless read timed out",
                    ));
                }
                continue;
            }
            if !matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ) {
                return Err(err);
            }
            let remaining = self.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(err);
            }
            let next_slice = remaining
                .min(SOCKET_POLL_SLICE)
                .max(Duration::from_millis(10));
            if next_slice != slice {
                let _ = self.stream.set_read_timeout(Some(next_slice));
                slice = next_slice;
            }
        }
        Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "Wireless service stopped",
        ))
    }
}

pub(super) struct Peer {
    input: BufReader<PeerInput>,
    pub(super) sync: super::sync::Sync,
    pub name: String,
    pub formats: Vec<String>,
    ack: bool,
    can_delete: bool,
    uuid_filenames: bool,
    path_lengths: std::collections::HashMap<String, usize>,
    pub(super) cover_width: Option<u32>,
    pub(super) cover_height: u32,
    packet_size: usize,
    cover_quality: u8,
    pub(super) auto_disconnect_secs: Option<u64>,
    use_cache: bool,
    device_id: String,
    library: String,
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.trunc() as u64)
    })
}

fn last_modified_matches(cached: &Value, index: &Value) -> bool {
    let Some(idx_raw) = folder::device_timestamp_str(index).map(str::trim) else {
        return false;
    };
    if bindery_catalogue::is_undefined_datetime(idx_raw) {
        return false;
    }
    let Some(cached_raw) = folder::device_timestamp_str(cached).map(str::trim) else {
        return false;
    };
    if bindery_catalogue::is_undefined_datetime(cached_raw) {
        return false;
    }
    if cached_raw == idx_raw {
        return true;
    }
    match (
        folder::parse_device_timestamp(cached_raw),
        folder::parse_device_timestamp(idx_raw),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn parse_compression_quality(settings: &Value) -> u8 {
    let raw = &settings["extra_customization"][13];
    if raw.is_null() {
        return 75;
    }
    raw.as_u64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        .filter(|q| (50..=99).contains(q))
        .unwrap_or(70) as u8
}

fn valid_extensions_with_extras(settings: &Value) -> Vec<String> {
    let mut exts = EXTENSIONS.clone();
    if let Some(extra) = settings["extra_customization"][16].as_str() {
        for raw in extra.split(',') {
            let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
            if !ext.is_empty() && !exts.iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
                exts.push(ext);
            }
        }
    }
    exts
}

pub(super) type Collections = std::collections::BTreeMap<String, Vec<String>>;

fn compute_collections<'a>(
    books: impl IntoIterator<Item = &'a Value>,
    uploaded: &[Value],
) -> io::Result<Option<Collections>> {
    let settings = folder::config_file(super::preferences::FILE)?;
    let attrs = settings["extra_customization"][8]
        .as_str()
        .unwrap_or_default();
    if attrs.trim().is_empty() {
        return Ok(None);
    }
    let global = folder::config_file("global.py.json")?;
    let rules = crate::collections::Rules::new(attrs, &global)?;
    let manual = global["manage_device_metadata"]
        .as_str()
        .unwrap_or("manual")
        == "manual";
    let new = uploaded
        .iter()
        .filter_map(|m| m["lpath"].as_str())
        .collect::<std::collections::HashSet<_>>();
    let mut groups = std::collections::BTreeMap::new();
    for book in books {
        let Some(path) = book["lpath"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let derive = rules.auto || new.contains(path);
        let existing = if manual || !derive {
            serde_json::from_value::<Vec<String>>(book["device_collections"].clone())
                .unwrap_or_default()
        } else {
            vec![]
        };
        for (name, rank) in rules.groups(book, &existing, derive) {
            groups
                .entry(name)
                .or_insert_with(std::collections::BTreeMap::new)
                .insert(path, rank);
        }
    }
    Ok(Some(
        groups
            .into_iter()
            .map(|(name, paths)| {
                let mut entries = paths.into_iter().collect::<Vec<_>>();
                entries.sort_by(|a, b| rules.compare(&a.1, &b.1));
                (
                    name,
                    entries
                        .into_iter()
                        .map(|(path, _)| path.to_owned())
                        .collect(),
                )
            })
            .collect(),
    ))
}

impl Peer {
    pub(super) fn open(
        stream: TcpStream,
        library: &LibraryIdentity,
        password: &str,
        stop: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        stream.set_nonblocking(false)?;
        let settings = folder::config_file(super::preferences::FILE).unwrap_or(Value::Null);
        let cover_quality = parse_compression_quality(&settings);
        let use_cache_pref = settings["extra_customization"][14]
            .as_bool()
            .unwrap_or(true);
        let auto_disconnect_secs = settings["extra_customization"][10]
            .as_bool()
            .unwrap_or(false)
            .then_some(1800);
        let valid_extensions = valid_extensions_with_extras(&settings);
        let mut peer = Self {
            input: BufReader::new(PeerInput::new(stream, stop)?),
            sync: Default::default(),
            name: String::new(),
            formats: vec![],
            ack: false,
            can_delete: false,
            uuid_filenames: false,
            path_lengths: Default::default(),
            cover_width: None,
            cover_height: 160,
            packet_size: 64 * 1024,
            cover_quality,
            auto_disconnect_secs,
            use_cache: false,
            device_id: String::new(),
            library: library.uuid.clone(),
        };
        let challenge = if password.is_empty() {
            String::new()
        } else {
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
        };
        let expected = format!(
            "{:x}",
            Sha1::digest(format!("{password}{challenge}").as_bytes())
        );
        let tweaks = Value::Object(bindery_catalogue::preferences::read_tweaks());
        let info = peer.call(9, json!({
            "serverProtocolVersion": 1,
            "validExtensions": valid_extensions,
            "passwordChallenge": challenge,
            "currentLibraryName": library.name,
            "currentLibraryUUID": library.uuid,
            "pubdateFormat": tweaks["gui_pubdate_display_format"].as_str().unwrap_or("MMM yyyy"),
            "timestampFormat": tweaks["gui_timestamp_display_format"].as_str().unwrap_or("dd MMM yyyy"),
            "lastModifiedFormat": tweaks["gui_last_modified_display_format"].as_str().unwrap_or("dd MMM yyyy"),
            "calibre_version": crate::CALIBRE_COMPAT_VERSION_TUPLE,
            "canSupportUpdateBooks": true,
            "canSupportLpathChanges": true
        }))?;
        let packet_size = json_u64(&info["maxBookContentPacketLen"])
            .unwrap_or(0)
            .min(64 * 1024) as usize;
        if ![
            "versionOK",
            "canStreamBooks",
            "canStreamMetadata",
            "canReceiveBookBinary",
        ]
        .iter()
        .all(|key| info[key].as_bool() == Some(true))
            || packet_size == 0
        {
            return Err(io::Error::other(
                "The reader does not support calibre wireless protocol version 1",
            ));
        }
        if info["appName"] == "CalibreCompanion"
            && info["ccVersionNumber"].as_f64().is_some_and(|v| v < 128.0)
        {
            // The misspelling is part of the SmartDevice wire protocol.
            match peer.call(17, json!({"messageKind":2,"lastestKnownAppVersion":128})) {
                Ok(_) => {}
                Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => {}
                Err(e) => return Err(e),
            }
        }
        if !password.is_empty() {
            let hash = info["passwordHash"].as_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Missing wireless password response",
                )
            })?;
            if hash != expected {
                peer.input
                    .get_mut()
                    .set_write_timeout(Duration::from_secs(2));
                peer.input.get_mut().set_timeout(Duration::from_secs(2));
                let _ = peer.call(17,json!({"messageKind":1, "currentLibraryName":library.name,"currentLibraryUUID":library.uuid}));
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Wireless password rejected",
                ));
            }
        }
        peer.packet_size = packet_size;
        peer.name = ["deviceName", "deviceKind"]
            .into_iter()
            .filter_map(|key| info[key].as_str())
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("Wireless reader")
            .into();
        peer.cover_height = info["coverHeight"]
            .as_f64()
            .filter(|&v| v.is_finite() && v >= 1.0)
            .map(|v| v.round().clamp(1.0, 2048.0) as u32)
            .unwrap_or(160);
        peer.cover_width = info["coverWidth"]
            .as_f64()
            .filter(|&v| v.is_finite() && v >= 1.0)
            .map(|v| v.round().clamp(1.0, 2048.0) as u32);
        peer.path_lengths = info["extensionPathLengths"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(ext, v)| {
                let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
                if ext.is_empty() {
                    return None;
                }
                Some((ext, usize::try_from(json_u64(v)?).ok()?))
            })
            .collect();
        peer.uuid_filenames = info["useUuidFileNames"] == true;
        peer.sync.configure(library, &info);
        peer.ack = info["canSendOkToSendbook"] == true;
        peer.can_delete = info["canDeleteMultipleBooks"] == true;
        peer.use_cache = info["canUseCachedMetadata"] == true && use_cache_pref;
        let mut seen_formats = std::collections::HashSet::new();
        peer.formats = info["acceptedExtensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .filter(|ext| !ext.is_empty() && seen_formats.insert(ext.clone()))
            .collect();
        if peer.formats.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The wireless reader did not report any supported book formats.",
            ));
        }
        let mut drive = peer.call(3, json!({}))?["device_info"].clone();
        if !drive.is_object() {
            drive = json!({});
        }
        if drive["device_store_uuid"]
            .as_str()
            .is_none_or(str::is_empty)
        {
            drive["device_store_uuid"] = json!(Uuid::new_v4().to_string());
        }
        if drive["device_name"].as_str().is_none_or(str::is_empty) {
            drive["device_name"] = json!(peer.gui_name());
        }
        drive["location_code"] = json!("main");
        drive["last_library_uuid"] = json!(library.uuid);
        drive["calibre_version"] = json!(crate::CALIBRE_COMPAT_VERSION);
        drive["prefix"] = json!("");
        drive["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
        peer.device_id = drive["device_store_uuid"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        peer.call(1, drive)?;
        if info["canAcceptLibraryInfo"] == true {
            let mut fields: Value =
                serde_json::from_str(include_str!("../../data/field_metadata.json"))?;
            let live_custom = library
                .root
                .as_deref()
                .and_then(|root| bindery_catalogue::custom::device_fields(root, None).ok());
            let custom_fields = live_custom.as_ref().unwrap_or(&library.custom_fields);
            if let Some(base) = fields.as_object_mut() {
                let n = custom_fields
                    .values()
                    .filter_map(|f| f["rec_index"].as_u64())
                    .max()
                    .unwrap_or(22)
                    .saturating_sub(22);
                for field in base.values_mut() {
                    if let Some(i) = field["rec_index"].as_u64().filter(|i| *i > 22) {
                        field["rec_index"] = json!(i + n);
                    }
                }
                base.extend(custom_fields.clone());
            }
            let prefs = folder::config_file("metadata_sources/global.json")?;
            let links = prefs["id_link_rules"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            peer.call(19,json!({"libraryName":library.name,"libraryUuid":library.uuid,"fieldMetadata":fields,"otherInfo":{"id_link_rules":links}}))?;
        }
        Ok(peer)
    }
    pub(super) fn gui_name(&self) -> String {
        if self.name == "Wireless reader" {
            "Wireless device".into()
        } else {
            format!("Wireless device: {}", self.name)
        }
    }
    fn write(&mut self, code: u8, body: Value) -> io::Result<()> {
        let bytes = serde_json::to_vec(&(code, body))?;
        let mut frame = Vec::with_capacity(bytes.len() + 12);
        write!(&mut frame, "{}", bytes.len())?;
        frame.extend_from_slice(&bytes);
        self.input.get_mut().write_all_checked(&frame)
    }
    #[cfg(test)]
    fn write_frame(dst: &mut TcpStream, code: u8, body: Value) -> io::Result<()> {
        let bytes = serde_json::to_vec(&(code, body))?;
        write!(dst, "{}", bytes.len())?;
        dst.write_all(&bytes)
    }
    fn receive(&mut self) -> io::Result<Value> {
        self.read_reply(false)
    }
    fn read_reply(&mut self, awaiting_transfer: bool) -> io::Result<Value> {
        let mut prefix = Vec::with_capacity(8);
        loop {
            let buffer = self.input.fill_buf()?;
            let Some(&b) = buffer.first() else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Reader disconnected",
                ));
            };
            if b == b'[' {
                break;
            }
            if !b.is_ascii_digit() || prefix.len() >= 8 {
                return Err(io::Error::other("Invalid wireless message length"));
            }
            prefix.push(b);
            self.input.consume(1);
        }
        let len = std::str::from_utf8(&prefix)
            .unwrap_or("")
            .parse::<usize>()
            .map_err(io::Error::other)?;
        if !(2..=MAX_FRAME).contains(&len) {
            return Err(io::Error::other(
                "Wireless message exceeds the supported size",
            ));
        }
        let mut frame = vec![0; len];
        self.input.read_exact(&mut frame)?;
        let (code, body): (u8, Value) = serde_json::from_slice(&frame)?;
        if code == 20 && awaiting_transfer {
            return Err(io::Error::other(TransferRefused::new(
                body["message"]
                    .as_str()
                    .unwrap_or("Reader declined this book")
                    .into(),
            )));
        }
        if code != 0 {
            return Err(io::Error::other(PeerRejected(
                body["message"]
                    .as_str()
                    .unwrap_or("Reader rejected the request")
                    .into(),
            )));
        }
        Ok(body)
    }
    pub(super) fn call(&mut self, code: u8, body: Value) -> io::Result<Value> {
        self.write(code, body)?;
        self.receive()
    }
    /// Send a DISPLAY_MESSAGE toast. A peer that rejects opcode 17 leaves the
    /// stream synchronized, so only transport errors fail the session.
    pub(super) fn display_toast(&mut self, message: &str) -> io::Result<()> {
        match self.call(17, json!({"messageKind": 3, "message": message})) {
            Ok(_) => Ok(()),
            Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => Ok(()),
            Err(e) => Err(e),
        }
    }
    pub(super) fn keepalive(&mut self) -> io::Result<()> {
        self.call(12, json!({}))?;
        Ok(())
    }
    pub(super) fn eject(&mut self) {
        self.input
            .get_mut()
            .set_write_timeout(Duration::from_millis(250));
        self.input.get_mut().set_timeout(Duration::from_millis(500));
        if self.write(12, json!({"ejecting": true})).is_ok()
            && self.input.get_mut().stream.flush().is_ok()
        {
            let _ = self.receive();
        }
    }
    fn resolve_new_books(&mut self, metadata: &mut [Value]) -> io::Result<bool> {
        let mut updates = Vec::new();
        let is_new = |item: &Value| {
            item.get("_new_book_")
                .is_some_and(|v| v == true || v.as_i64().is_some_and(|n| n != 0))
        };
        let total = metadata.iter().filter(|item| is_new(item)).count();
        for (position, item) in metadata.iter_mut().filter(|item| is_new(item)).enumerate() {
            let Some(lpath) = item["lpath"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };
            let ext = Path::new(&lpath)
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| {
                    !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric())
                })
                .unwrap_or("bin");
            let tmp_dir = tempfile::tempdir()?;
            let tmp_path = tmp_dir.path().join(format!("sideloaded.{ext}"));
            match self.download_at(&lpath, &tmp_path, position, total) {
                Ok(()) => {}
                Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => continue,
                Err(e) => return Err(e),
            }
            if let Ok(parsed) = bindery_formats::read_metadata(&tmp_path) {
                if !parsed.title.is_empty() {
                    item["title"] = json!(parsed.title);
                }
                if !parsed.authors.is_empty() {
                    item["authors"] = json!(parsed.authors);
                }
                if let Some(v) = parsed.author_sort {
                    item["author_sort"] = json!(v);
                }
                if let Some(v) = parsed.title_sort {
                    item["title_sort"] = json!(v);
                }
                if let Some(v) = parsed.series {
                    item["series"] = json!(v);
                }
                if let Some(v) = parsed.series_index {
                    item["series_index"] = json!(v);
                }
                if let Some(v) = parsed.publisher {
                    item["publisher"] = json!(v);
                }
                if let Some(v) = parsed.comments {
                    item["comments"] = json!(v);
                }
                if !parsed.tags.is_empty() {
                    item["tags"] = json!(parsed.tags);
                }
                if !parsed.languages.is_empty() {
                    item["languages"] = json!(parsed.languages);
                }
                if !parsed.identifiers.is_empty() {
                    item["identifiers"] = json!(parsed.identifiers);
                }
                if let Some(v) = parsed.pubdate {
                    item["pubdate"] = json!(v);
                }
                if let Some(v) = parsed.rating {
                    item["rating"] = json!(v);
                }
            }
            if let Some(obj) = item.as_object_mut() {
                obj.remove("_new_book_");
            }
            item["_series_sort_"] = json!(
                bindery_catalogue::export::filename_field(item, "series", 0, "")
                    .unwrap_or_default()
            );
            updates.push(item.clone());
        }
        if !updates.is_empty()
            && let Some(collections) = self.send_metadata(&updates, metadata.iter(), false)?
        {
            super::cache::remember_collections_in_slice(metadata, &collections);
        }
        Ok(!updates.is_empty())
    }
    pub(super) fn books(&mut self, cache: &mut BookCache) -> io::Result<Vec<DeviceBook>> {
        cache.select(&self.device_id, &self.library);
        let reply = self.call(
            6,
            json!({"canStream":true,"canScan":true,"willUseCachedMetadata":self.use_cache,"supportsSync":self.sync.read(),"canSupportBookFormatSync":self.sync.root.is_some()}),
        )?;
        let count = json_u64(&reply["count"])
            .ok_or_else(|| io::Error::other("Reader omitted book count"))?;
        if count > 1_000_000 {
            return Err(io::Error::other("Reader reported too many books"));
        }
        let will_use_cache = self.use_cache && !flag_disabled(&reply["willUseCachedMetadata"]);
        let mut metadata = Vec::new();
        if will_use_cache {
            let mut by_ext = std::collections::HashMap::new();
            for (path, book) in &cache.books {
                let normalized = crate::normalize_lpath(path);
                if let (Some(uuid), Some(ext)) = (
                    book["uuid"].as_str(),
                    Path::new(&normalized).extension().and_then(|s| s.to_str()),
                ) {
                    by_ext
                        .entry((uuid.to_ascii_lowercase(), ext.to_ascii_lowercase()))
                        .and_modify(|v| *v = None)
                        .or_insert(Some(book));
                }
            }
            let mut missing = Vec::new();
            for _ in 0..count {
                let index = self.receive()?;
                let known = match index["lpath"].as_str().filter(|s| !s.is_empty()) {
                    Some(path) => cache.get(path),
                    None => index["uuid"]
                        .as_str()
                        .zip(
                            index["extension"]
                                .as_str()
                                .map(|s| s.trim_start_matches('.').to_ascii_lowercase()),
                        )
                        .and_then(|(u, ext)| {
                            by_ext
                                .get(&(u.to_ascii_lowercase(), ext))
                                .copied()
                                .flatten()
                        }),
                };
                if let Some(book) = known.filter(|book| {
                    book["uuid"]
                        .as_str()
                        .zip(index["uuid"].as_str())
                        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                        && last_modified_matches(&book["last_modified"], &index["last_modified"])
                }) {
                    let mut book = book.clone();
                    for key in [
                        "_sync_type_",
                        "_is_read_",
                        "_last_read_date_",
                        "_format_mtime_",
                    ] {
                        if let Some(val) = index.get(key) {
                            book[key] = val.clone();
                        } else if let Some(obj) = book.as_object_mut() {
                            obj.remove(key);
                        }
                    }
                    metadata.push(book);
                } else if let Some(key) = index.get("priKey").filter(|v| !v.is_null()) {
                    missing.push(key.clone());
                } else if index["lpath"].as_str().is_some_and(|s| !s.is_empty())
                    && index["title"].as_str().is_some()
                {
                    metadata.push(index);
                } else {
                    return Err(io::Error::other("Reader omitted book cache key"));
                }
            }
            self.write(12, json!({"count":missing.len()}))?;
            // Stock clients can wait for every key before replying. Others
            // stream large records immediately, so drain replies concurrently.
            if !missing.is_empty() {
                let mut output = self.input.get_ref().stream.try_clone()?;
                let stop = self.input.get_ref().stop.clone();
                let write_timeout = self.input.get_ref().write_timeout;
                let abort = Arc::new(AtomicBool::new(false));
                self.input.get_mut().abort = Some(abort.clone());
                let scope_result = std::thread::scope(|scope| -> io::Result<()> {
                    let missing_ref = &missing;
                    let writer_abort = abort.clone();
                    let writer = scope.spawn(move || {
                        for key in missing_ref {
                            let bytes = serde_json::to_vec(&(12u8, json!({"priKey":key})))?;
                            let mut frame = Vec::with_capacity(bytes.len() + 12);
                            write!(&mut frame, "{}", bytes.len())?;
                            frame.extend_from_slice(&bytes);
                            if let Err(e) = write_all_interruptible(
                                &mut output,
                                &frame,
                                &stop,
                                Some(&writer_abort),
                                write_timeout,
                            ) {
                                writer_abort.store(true, Ordering::Release);
                                let _ = output.shutdown(std::net::Shutdown::Both);
                                return Err(e);
                            }
                        }
                        Ok(())
                    });
                    for _ in &missing {
                        match self.receive() {
                            Ok(book) => metadata.push(book),
                            Err(e) => {
                                abort.store(true, Ordering::Release);
                                let _ = self
                                    .input
                                    .get_ref()
                                    .stream
                                    .shutdown(std::net::Shutdown::Both);
                                return Err(e);
                            }
                        }
                    }
                    writer
                        .join()
                        .map_err(|_| io::Error::other("Wireless cache request failed"))?
                });
                self.input.get_mut().abort = None;
                scope_result?;
            }
        } else {
            for _ in 0..count {
                metadata.push(self.receive()?);
            }
        }
        for row in &mut metadata {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("_series_sort_");
            }
        }
        let sent_sideloads = self.resolve_new_books(&mut metadata)?;
        // Preserve ambiguity if repeated paths get collapsed into the cache.
        let mut seen = std::collections::HashSet::new();
        for row in &mut metadata {
            if let Some(path) = row["lpath"].as_str()
                && !seen.insert(unicase::UniCase::new(crate::normalize_lpath(path)))
            {
                row["uuid"] = Value::Null;
            }
        }
        self.synchronize(&mut metadata, sent_sideloads)?;
        let books = metadata
            .iter()
            .map(DeviceBook::from_metadata)
            .collect::<io::Result<Vec<_>>>()?;
        cache.books = books
            .iter()
            .zip(metadata)
            .map(|(b, m)| (b.path.clone(), m))
            .collect();
        // Persistence is optional on read-only or full hosts.
        let _ = cache.persist();
        Ok(books)
    }
    pub(super) fn decorate_metadata(&self, directory: Option<&Path>, metadata: &mut Value) {
        if let Some(dir) = directory
            && let Some(cover) = crate::covers::library_thumbnail(
                dir,
                metadata["title"].as_str().unwrap_or_default(),
                &crate::device_db::author_names(&metadata["authors"])
                    .collect::<Vec<_>>()
                    .join(" & "),
                self.cover_width,
                self.cover_height,
                self.cover_quality,
            )
        {
            metadata["thumbnail"] = json!([
                cover.width,
                cover.height,
                base64::engine::general_purpose::STANDARD.encode(&cover.jpeg)
            ]);
        }
        metadata["_series_sort_"] = json!(
            bindery_catalogue::export::filename_field(metadata, "series", 0, "")
                .unwrap_or_default()
        );
        self.sync.apply_read_state(metadata);
    }
    pub(super) fn rename_device(&mut self, name: &str) -> io::Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                TransferRefused::new("Device name cannot be empty.".into()),
            ));
        }
        match self.call(2, json!({"location_code": "main", "name": trimmed})) {
            Ok(_) => {
                self.name = trimmed.to_owned();
                Ok(())
            }
            Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => {
                Err(TransferRefused::wrap(e))
            }
            Err(e) => Err(e),
        }
    }
    pub(super) fn wire_metadata(&self, book: &TransferBook) -> Value {
        let mut metadata = book.template_metadata().into_owned();
        self.decorate_metadata(book.file.parent(), &mut metadata);
        metadata
    }
    /// Update every copy of the same library UUID. Reader paths, byte sizes and
    /// reader-only state belong to the remote file, independent of library edits.
    pub(super) fn update_metadata(
        &mut self,
        book: &TransferBook,
        cache: &mut BookCache,
    ) -> io::Result<Option<Vec<DeviceBook>>> {
        let Some(uuid) = book.metadata["uuid"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        let mut paths = Vec::new();
        let mut updates = Vec::new();
        let mut fresh: Option<Value> = None;
        for (path, old) in cache.books.iter().filter(|(_, v)| {
            v["uuid"]
                .as_str()
                .map(str::trim)
                .is_some_and(|u| u.eq_ignore_ascii_case(uuid))
        }) {
            let fresh = fresh.get_or_insert_with(|| self.wire_metadata(book));
            let mut merged = old.clone();
            for (key, value) in fresh.as_object().into_iter().flatten() {
                if !matches!(
                    key.as_str(),
                    "lpath" | "size" | "device_collections" | "path"
                ) {
                    merged[key] = value.clone();
                }
            }
            paths.push(path.clone());
            updates.push(merged);
        }
        if updates.is_empty() {
            return Ok(None);
        }
        let all_books = cache
            .books
            .iter()
            .filter(|(p, _)| !paths.contains(p))
            .map(|(_, v)| v)
            .chain(updates.iter());
        let collections = self.send_metadata(&updates, all_books, true)?;
        for (path, merged) in paths.into_iter().zip(&updates) {
            cache.insert(&path, merged.clone());
        }
        if let Some(collections) = collections {
            cache.remember_collections(&collections);
        }
        let _ = cache.persist();
        Ok(Some(cache.device_books()))
    }
    pub(super) fn send_metadata<'a>(
        &mut self,
        books: &[Value],
        all_books: impl IntoIterator<Item = &'a Value>,
        from_library: bool,
    ) -> io::Result<Option<Collections>> {
        let count = books.len();
        let collections = compute_collections(all_books, if from_library { books } else { &[] })?;
        self.write(
            7,
            json!({"count":count,"collections":collections.as_ref().unwrap_or(&Collections::new()),"willStreamMetadata":true,"supportsSync":self.sync.read()}),
        )?;
        for (i, item) in books.iter().enumerate() {
            self.write(
                16,
                json!({"index":i,"count":count,"data":item,"supportsSync":self.sync.read()}),
            )?;
        }
        self.keepalive()?;
        Ok(collections)
    }
    fn resolve_upload_path(
        &self,
        book: &TransferBook,
        cache: &BookCache,
        settings: &Value,
    ) -> io::Result<String> {
        let uuid = book.metadata["uuid"]
            .as_str()
            .filter(|s| !s.trim().is_empty());
        let mut existing = cache.books.iter().filter(|(path, m)| {
            uuid.zip(m["uuid"].as_str())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                && Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(&book.format))
        });
        let prior = existing
            .next()
            .filter(|_| existing.next().is_none())
            .map(|(p, _)| p.to_owned());
        if let Some(previous) = prior
            && settings["extra_customization"][12]
                .as_bool()
                .unwrap_or(true)
        {
            Ok(previous)
        } else if self.uuid_filenames
            && let Some(id) = uuid.filter(|id| {
                !id.is_empty()
                    && id.len() < 160
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            Ok(format!("{id}.{}", book.format))
        } else {
            super::path::upload(
                book,
                settings["save_template"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("{title} - {authors} ({id})"),
                settings["use_subdirs"].as_bool().unwrap_or(true),
                self.path_lengths
                    .get(
                        &book
                            .format
                            .trim()
                            .trim_start_matches('.')
                            .to_ascii_lowercase(),
                    )
                    .copied()
                    .unwrap_or(40),
            )
        }
    }
    fn execute_staged_batch<T>(
        &mut self,
        batch: Vec<(T, StagedPayload)>,
        total_bytes: u64,
        targets: &mut UploadTargets,
        mut on_sent: impl FnMut(T, &str, Value, &mut UploadTargets) -> Value,
    ) -> io::Result<(Vec<Value>, Option<io::Error>)> {
        if !batch.is_empty() {
            self.check_space(total_bytes)?;
        }
        let total = batch.len();
        let mut sent = Vec::with_capacity(total);
        let mut refused = None;
        for (pos, (tag, payload)) in batch.into_iter().enumerate() {
            let requested = payload.path.clone();
            match self.send_payload(payload, targets, (pos, total)) {
                Ok(meta) => sent.push(on_sent(tag, &requested, meta, targets)),
                Err(e)
                    if e.get_ref()
                        .is_some_and(|inner| inner.is::<TransferRefused>()) =>
                {
                    refused = Some(e);
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok((sent, refused))
    }
    pub(super) fn upload_batch(
        &mut self,
        books: Vec<TransferBook>,
        cache: &mut BookCache,
    ) -> io::Result<Vec<DeviceBook>> {
        if books.is_empty() {
            return Ok(cache.device_books());
        }
        let settings =
            folder::config_file(super::preferences::FILE).map_err(TransferRefused::wrap)?;
        let mut batch = Vec::with_capacity(books.len());
        let mut total_bytes = 0u64;
        // Check the live inventory and earlier destinations in this batch before
        // announcing the transfer count. A local refusal leaves framing intact.
        let mut targets = UploadTargets::from_inventory(cache.books.values());
        let mut skipped = Vec::new();
        for book in books {
            let path = self
                .resolve_upload_path(&book, cache, &settings)
                .map_err(TransferRefused::wrap)?;
            if let Some(staged) = stage_upload(
                &mut targets,
                &mut total_bytes,
                &mut skipped,
                (),
                path,
                book,
                None,
            )? {
                batch.push(staged);
            }
        }
        let (uploaded, refused) = self.execute_staged_batch(
            batch,
            total_bytes,
            &mut targets,
            |(), requested, mut meta, targets| {
                if let Some(path) = meta["lpath"].as_str().map(str::to_owned) {
                    let (released, previous) = targets.complete(requested, &path);
                    let mut shelves = None;
                    if let Some(prev_req) = released
                        && let Some(existing) = cache.remove(&prev_req)
                    {
                        shelves = existing.get("device_collections").cloned();
                    }
                    if let Some(previous) = previous
                        && let Some(existing) = cache.remove(&previous)
                        && shelves.is_none()
                    {
                        shelves = existing.get("device_collections").cloned();
                    }
                    if let Some(shelves) = shelves {
                        meta["device_collections"] = shelves;
                    }
                    cache.insert(&path, meta.clone());
                }
                meta
            },
        )?;
        if !uploaded.is_empty() {
            let collections = self.send_metadata(&uploaded, cache.books.values(), true)?;
            // Later batches treat these as existing books. Keep the memberships
            // acknowledged by the reader, including any it already owned.
            if let Some(collections) = collections {
                cache.remember_collections(&collections);
            }
            let _ = cache.persist();
        }
        finish_batch_errors(skipped, refused, uploaded.len(), true)?;
        Ok(cache.device_books())
    }
    pub(super) fn refresh_formats(
        &mut self,
        books: Vec<(usize, String, TransferBook)>,
        inventory: &mut [Value],
    ) -> io::Result<()> {
        if books.is_empty() {
            return Ok(());
        }
        let mut batch = Vec::with_capacity(books.len());
        let mut total_bytes = 0u64;
        let mut targets = UploadTargets::from_inventory(inventory.iter());
        let mut skipped = Vec::new();
        for (index, path, book) in books {
            // Refreshing the file must not drop the reader's own shelves from
            // either SEND_BOOK or the following SEND_BOOKLISTS inventory.
            let collections = inventory[index].get("device_collections");
            if let Some(staged) = stage_upload(
                &mut targets,
                &mut total_bytes,
                &mut skipped,
                index,
                path,
                book,
                collections,
            )? {
                batch.push(staged);
            }
        }
        let (refreshed, refused) = self.execute_staged_batch(
            batch,
            total_bytes,
            &mut targets,
            |index, requested, meta, targets| {
                if let Some(path) = meta["lpath"].as_str() {
                    targets.complete(requested, path);
                }
                inventory[index] = meta.clone();
                meta
            },
        )?;
        if !refreshed.is_empty()
            && let Some(collections) = self.send_metadata(&refreshed, inventory.iter(), true)?
        {
            super::cache::remember_collections_in_slice(inventory, &collections);
        }
        finish_batch_errors(skipped, refused, refreshed.len(), false)
    }
    fn space_value(&mut self, opcode: u8, field: &str) -> io::Result<u64> {
        let reply = match self.call(opcode, json!({})) {
            Ok(reply) => reply,
            // A complete refusal leaves the stream synchronized.
            Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    TransferRefused::new(e.to_string()),
                ));
            }
            Err(e) => return Err(e),
        };
        json_u64(&reply[field]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                TransferRefused::new("This reader did not report its storage capacity.".into()),
            )
        })
    }

    pub(super) fn storage(&mut self) -> io::Result<(u64, u64)> {
        let total = match self.space_value(4, "total_space_on_device") {
            Ok(bytes) => bytes,
            // Match Calibre's total_space(): a non-OK or missing TOTAL_SPACE
            // leaves the stream synchronized and reports 0 when FREE_SPACE succeeds.
            Err(e)
                if e.kind() == io::ErrorKind::Unsupported
                    && e.get_ref().is_some_and(|v| v.is::<TransferRefused>()) =>
            {
                0
            }
            Err(e) => return Err(e),
        };
        Ok((total, self.space_value(5, "free_space_on_device")?))
    }

    fn check_space(&mut self, len: u64) -> io::Result<()> {
        let settings =
            folder::config_file(super::preferences::FILE).map_err(TransferRefused::wrap)?;
        let ignore_space = settings["extra_customization"][super::preferences::IGNORE_FREE_SPACE]
            .as_bool()
            .unwrap_or(false);
        if !ignore_space {
            let available = self.space_value(5, "free_space_on_device")?;
            if available < len.saturating_add(2 * 1024 * 1024) {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    TransferRefused::new("There is insufficient free space in main memory".into()),
                ));
            }
        }
        Ok(())
    }
    fn send_payload(
        &mut self,
        payload: StagedPayload,
        targets: &mut UploadTargets,
        position: (usize, usize),
    ) -> io::Result<Value> {
        let StagedPayload {
            book_file,
            mut path,
            prepared,
            mut metadata,
            size: len,
        } = payload;
        let mut file = File::open(&prepared.path).map_err(TransferRefused::wrap)?;
        self.decorate_metadata(book_file.parent(), &mut metadata);
        if self.sync.formats() {
            metadata["_format_mtime_"] = json!(chrono::Utc::now().to_rfc3339());
        }
        metadata["lpath"] = json!(path);
        metadata["size"] = json!(len);
        self.write(8,json!({"lpath":path,"length":len,"metadata":metadata,"thisBook":position.0,"totalBooks":position.1,"willStreamBooks":true,"willStreamBinary":true,"wantsSendOkToSendbook":self.ack,"canSupportLpathChanges":true}))?;
        if self.ack {
            let ack = self.read_reply(true)?;
            if let Some(changed) = ack["lpath"].as_str()
                && changed != path
            {
                // A refusal here must end the connection. The peer expects
                // raw bytes next and would treat any further frame as data.
                let normalized = UploadTargets::normalize(changed)?;
                if unicase::UniCase::new(normalized.as_str())
                    != unicase::UniCase::new(path.as_str())
                {
                    targets.reserve(&normalized, metadata["uuid"].as_str())?;
                }
                path = normalized;
            }
        }
        let mut remaining = len;
        let mut buffer = vec![0; self.packet_size];
        while remaining > 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            self.input.get_mut().write_all_checked(&buffer[..n])?;
            remaining -= n as u64;
        }
        metadata["lpath"] = json!(path);
        Ok(metadata)
    }
    pub(super) fn download(&mut self, lpath: &str, output: &Path) -> io::Result<()> {
        match self.download_at(lpath, output, 0, 1) {
            // The reader sent a complete error frame instead of starting a payload.
            Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => {
                Err(TransferRefused::wrap(e))
            }
            result => result,
        }
    }

    fn download_at(
        &mut self,
        lpath: &str,
        output: &Path,
        position: usize,
        total: usize,
    ) -> io::Result<()> {
        let mut file = folder::dest_parent(output)
            .and_then(NamedTempFile::new_in)
            .map_err(TransferRefused::wrap)?;
        let reply = self.call(
            14,
            json!({"lpath":lpath,"position":0,"thisBook":position,"totalBooks":total,"canStream":true,"canStreamBinary":true}),
        )?;
        if flag_disabled(&reply["willStream"]) || flag_disabled(&reply["willStreamBinary"]) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Wireless reader requested unsupported non-streaming or non-binary download mode",
            ));
        }
        let length = json_u64(&reply["fileLength"])
            .ok_or_else(|| io::Error::other("Reader omitted the file length"))?;
        if io::copy(&mut (&mut self.input).take(length), &mut file)? != length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Reader disconnected before the transfer finished",
            ));
        }
        // The entire payload has been consumed. Saving it can fail independently.
        file.as_file().sync_all().map_err(TransferRefused::wrap)?;
        file.persist(output)
            .map_err(|e| TransferRefused::wrap(e.error))?;
        Ok(())
    }
    pub(super) fn delete(
        &mut self,
        path: &str,
        cache: &mut BookCache,
    ) -> io::Result<Vec<DeviceBook>> {
        // Older clients can still browse and transfer books without opcode 13.
        if !self.can_delete {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                TransferRefused::new(
                    "This wireless reader does not support deleting books.".into(),
                ),
            ));
        }
        let Some(entry) = cache.get(path) else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                TransferRefused::new("The book is no longer listed on this reader.".into()),
            ));
        };
        let wire_path = entry["lpath"].as_str().unwrap_or(path).to_owned();
        match self
            .call(13, json!({"lpaths":[wire_path]}))
            .and_then(|_| self.receive())
        {
            Ok(_) => {}
            Err(e) if e.get_ref().is_some_and(|v| v.is::<PeerRejected>()) => {
                return Err(TransferRefused::wrap(e));
            }
            Err(e) => return Err(e),
        }
        cache.remove(path);
        if let Some(collections) = self.send_metadata(&[], cache.books.values(), false)? {
            cache.remember_collections(&collections);
        }
        let _ = cache.persist();
        Ok(cache.device_books())
    }
}

fn flag_disabled(v: &Value) -> bool {
    v == false || v.as_i64() == Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener};

    fn loopback_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn spawn_peer_pair() -> (Peer, TcpStream) {
        let (client, server) = loopback_pair();
        let peer = Peer {
            input: BufReader::new(PeerInput::new(client, Arc::default()).unwrap()),
            sync: Default::default(),
            name: String::new(),
            formats: vec!["epub".into()],
            ack: false,
            can_delete: false,
            uuid_filenames: false,
            path_lengths: Default::default(),
            cover_width: None,
            cover_height: 160,
            packet_size: 4096,
            cover_quality: 75,
            auto_disconnect_secs: None,
            use_cache: false,
            device_id: String::new(),
            library: String::new(),
        };
        (peer, server)
    }

    fn read_frame(reader: &mut BufReader<TcpStream>) -> (u8, Value) {
        let mut len_buf = Vec::new();
        reader.read_until(b'[', &mut len_buf).unwrap();
        let n: usize = std::str::from_utf8(&len_buf[..len_buf.len() - 1])
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0u8; n];
        body[0] = b'[';
        reader.read_exact(&mut body[1..]).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn wireless_cover_quality_uses_the_stock_fallback_for_invalid_values() {
        assert_eq!(parse_compression_quality(&Value::Null), 75);
        let mut settings = json!({"extra_customization": vec![Value::Null; 14]});
        for (input, expected) in [
            (json!(49), 70),
            (json!("50"), 50),
            (json!(99), 99),
            (json!("bad"), 70),
            (json!(100), 70),
        ] {
            settings["extra_customization"][13] = input;
            assert_eq!(parse_compression_quality(&settings), expected);
        }
    }

    #[test]
    fn wireless_fallback_cover_does_not_double_escape_ampersands() {
        let (peer, _keep) = spawn_peer_pair();
        let dir = tempfile::tempdir().unwrap();
        let mut meta = json!({
            "title": "The Elements of Style",
            "authors": ["", "Strunk & White"],
            "thumbnail": Value::Null,
        });
        peer.decorate_metadata(Some(dir.path()), &mut meta);

        let expected = crate::covers::library_thumbnail(
            dir.path(),
            "The Elements of Style",
            "Strunk & White",
            None,
            160,
            75,
        )
        .unwrap();
        let escaped = crate::covers::library_thumbnail(
            dir.path(),
            "The Elements of Style",
            "Strunk && White",
            None,
            160,
            75,
        )
        .unwrap();

        let encoded = meta["thumbnail"][2].as_str().unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(decoded, expected.jpeg);
        assert_ne!(decoded, escaped.jpeg);
    }

    #[test]
    fn parse_timestamp_and_last_modified_reject_shifted_undefined_sentinels() {
        for sentinel in [
            "0100-12-31T18:00:00-06:00",
            "0100-12-31 18:00",
            "0101-01-01T00:00:00Z",
            "None",
            "",
        ] {
            assert_eq!(
                folder::parse_device_timestamp(sentinel),
                None,
                "input={sentinel:?}"
            );
            assert!(
                !last_modified_matches(&json!(sentinel), &json!(sentinel)),
                "sentinel={sentinel:?}"
            );
        }
        assert!(folder::parse_device_timestamp("2024-05-01T12:00:00Z").is_some());
        assert!(folder::parse_device_timestamp("2024-05-01 12:30").is_some());
        assert!(last_modified_matches(
            &json!("2024-05-01T12:00:00+00:00"),
            &json!("2024-05-01 12:00:00+00:00")
        ));
    }

    #[test]
    fn pre_wire_upload_and_refresh_errors_wrap_as_transfer_refused() {
        let (mut peer, mut server) = spawn_peer_pair();
        server
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        peer.uuid_filenames = true;

        // Missing source file fails in prepared_for before any wire bytes are sent.
        let missing = TransferBook {
            file: Path::new("/nonexistent/bindery-missing-book.epub").to_path_buf(),
            format: "epub".into(),
            metadata: json!({"title": "Missing", "authors": ["A"], "uuid": "u-missing"}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let mut cache = BookCache::default();
        let err = peer.upload_batch(vec![missing], &mut cache).unwrap_err();
        assert!(
            err.get_ref()
                .is_some_and(|inner| inner.is::<TransferRefused>()),
            "expected TransferRefused, got: {err:?}"
        );

        // Case-colliding inventory entries cause targets.reserve to fail in refresh_formats;
        // it must skip the colliding entry and return TransferRefused rather than raw io::Error.
        let tmp = tempfile::tempdir().unwrap();
        let epub = tmp.path().join("book.epub");
        std::fs::write(&epub, b"content").unwrap();
        let refresh_book = TransferBook {
            file: epub,
            format: "epub".into(),
            metadata: json!({"title": "Book", "authors": ["A"], "uuid": "u1"}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let mut inventory = vec![
            json!({"lpath": "Book.epub", "uuid": "u1"}),
            json!({"lpath": "book.epub", "uuid": "u2"}),
        ];
        let err = peer
            .refresh_formats(vec![(0, "Book.epub".into(), refresh_book)], &mut inventory)
            .unwrap_err();
        assert!(
            err.get_ref()
                .is_some_and(|inner| inner.is::<TransferRefused>()),
            "expected TransferRefused from refresh_formats, got: {err:?}"
        );
        // No bytes should have been written to the wire.
        let mut probe = [0u8; 1];
        let read_err = server.read(&mut probe).unwrap_err();
        assert!(matches!(
            read_err.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
    }

    #[test]
    fn books_deduplicates_lpath_case_insensitively() {
        let (mut peer, mut server) = spawn_peer_pair();
        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            assert_eq!(read_frame(&mut reader).0, 6);
            Peer::write_frame(&mut server, 0, json!({"count": 2})).unwrap();
            Peer::write_frame(
                &mut server,
                0,
                json!({"lpath": "Book.epub", "title": "First", "authors": ["A"], "uuid": "u1"}),
            )
            .unwrap();
            Peer::write_frame(
                &mut server,
                0,
                json!({"lpath": "book.epub", "title": "Second", "authors": ["B"], "uuid": "u2"}),
            )
            .unwrap();
            let (op, header) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(header["count"], 0);
            assert_eq!(read_frame(&mut reader).0, 12);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
        });
        let mut cache = BookCache::default();
        cache.select_in_memory(&peer.device_id, &peer.library);
        let books = peer.books(&mut cache).unwrap();
        reader_thread.join().unwrap();
        assert_eq!(books.len(), 2);
        assert_eq!(books[0].uuid.as_deref(), Some("u1"));
        assert_eq!(books[1].uuid, None);
    }

    #[test]
    fn books_respects_will_use_cached_metadata_false_and_zero_without_sending_noop_count() {
        for flag in [json!(false), json!(0)] {
            let (mut peer, mut server) = spawn_peer_pair();
            peer.use_cache = true;
            let reader_thread = std::thread::spawn(move || {
                let mut reader = BufReader::new(server.try_clone().unwrap());
                let (op, body) = read_frame(&mut reader);
                assert_eq!(op, 6);
                assert_eq!(body["willUseCachedMetadata"], true);
                Peer::write_frame(
                    &mut server,
                    0,
                    json!({"count": 1, "willUseCachedMetadata": flag}),
                )
                .unwrap();
                Peer::write_frame(
                    &mut server,
                    0,
                    json!({
                        "lpath": r"Author\Full.epub",
                        "title": "Full Record",
                        "authors": ["Writer"],
                        "uuid": "u-full"
                    }),
                )
                .unwrap();
                // Next command must be closing SEND_BOOKLISTS (not a stray cached-mode NOOP {"count": 0}).
                let (op, header) = read_frame(&mut reader);
                assert_eq!(op, 7);
                assert_eq!(header["count"], 0);
                let (op, sync_noop) = read_frame(&mut reader);
                assert_eq!(op, 12);
                assert!(sync_noop.get("count").is_none());
                Peer::write_frame(&mut server, 0, json!({})).unwrap();
                let (op, ka) = read_frame(&mut reader);
                assert_eq!(op, 12);
                assert!(ka.get("count").is_none());
                Peer::write_frame(&mut server, 0, json!({})).unwrap();
            });

            let mut cache = BookCache::default();
            cache.select_in_memory(&peer.device_id, &peer.library);
            let books = peer.books(&mut cache).unwrap();
            assert_eq!(books.len(), 1);
            assert_eq!(books[0].path, "Author/Full.epub");
            assert_eq!(books[0].title, "Full Record");
            peer.keepalive().unwrap();
            reader_thread.join().unwrap();
        }
    }

    #[test]
    fn books_cached_mode_hits_backslash_lpath_and_accepts_full_record_without_prikey() {
        let (mut peer, mut server) = spawn_peer_pair();
        peer.use_cache = true;
        peer.device_id = "dev-cache-test".into();
        peer.library = "lib-cache-test".into();

        let mut cache = BookCache::default();
        cache.select_in_memory(&peer.device_id, &peer.library);
        cache.insert(
            r"Author\Cached.epub",
            json!({
                "lpath": r"Author\Cached.epub",
                "title": "From Cache",
                "authors": ["Cached Author"],
                "uuid": "u-cached",
                "last_modified": "2026-04-01T12:00:00+00:00"
            }),
        );

        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            let (op, body) = read_frame(&mut reader);
            assert_eq!(op, 6);
            assert_eq!(body["willUseCachedMetadata"], true);
            // Omit willUseCachedMetadata -> defaults to true when self.use_cache is true.
            Peer::write_frame(&mut server, 0, json!({"count": 3})).unwrap();
            // 1. Backslash lpath must hit normalized cache entry (no priKey requested).
            Peer::write_frame(
                &mut server,
                0,
                json!({
                    "lpath": r"Author\Cached.epub",
                    "uuid": "u-cached",
                    "last_modified": "2026-04-01T12:00:00Z",
                    "priKey": 1
                }),
            )
            .unwrap();
            // 2. Full metadata record without priKey must be accepted directly.
            Peer::write_frame(
                &mut server,
                0,
                json!({
                    "lpath": r"Inline\Book.epub",
                    "title": "Inline Full",
                    "authors": ["Inline Author"],
                    "uuid": "u-inline"
                }),
            )
            .unwrap();
            // 3. Genuine cache miss with priKey must be fetched via NOOP.
            Peer::write_frame(
                &mut server,
                0,
                json!({
                    "lpath": "Fetched.epub",
                    "uuid": "u-fetched",
                    "last_modified": "2026-04-02T00:00:00Z",
                    "priKey": 9
                }),
            )
            .unwrap();

            let (op, count_msg) = read_frame(&mut reader);
            assert_eq!(op, 12);
            assert_eq!(count_msg["count"], 1);
            let (op, key_msg) = read_frame(&mut reader);
            assert_eq!(op, 12);
            assert_eq!(key_msg["priKey"], 9);
            Peer::write_frame(
                &mut server,
                0,
                json!({
                    "lpath": "Fetched.epub",
                    "title": "Fetched Book",
                    "authors": ["Fetched Author"],
                    "uuid": "u-fetched",
                    "last_modified": "2026-04-02T00:00:00Z"
                }),
            )
            .unwrap();
            let (op, header) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(header["count"], 0);
            assert_eq!(read_frame(&mut reader).0, 12);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
        });

        let books = peer.books(&mut cache).unwrap();
        reader_thread.join().unwrap();
        assert_eq!(books.len(), 3);
        assert_eq!(books[0].title, "From Cache");
        assert_eq!(books[0].path, "Author/Cached.epub");
        assert_eq!(books[1].title, "Inline Full");
        assert_eq!(books[1].path, "Inline/Book.epub");
        assert_eq!(books[2].title, "Fetched Book");

        // Incomplete index record omitting both priKey and title still fails.
        let (mut bad_peer, mut bad_server) = spawn_peer_pair();
        bad_peer.use_cache = true;
        let bad_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(bad_server.try_clone().unwrap());
            assert_eq!(read_frame(&mut reader).0, 6);
            Peer::write_frame(&mut bad_server, 0, json!({"count": 1})).unwrap();
            Peer::write_frame(
                &mut bad_server,
                0,
                json!({"lpath": "NoKey.epub", "uuid": "u-missing"}),
            )
            .unwrap();
        });
        let mut empty_cache = BookCache::default();
        empty_cache.select_in_memory(&bad_peer.device_id, &bad_peer.library);
        let err = bad_peer.books(&mut empty_cache).unwrap_err();
        bad_thread.join().unwrap();
        assert!(err.to_string().contains("cache key"), "{err}");
    }

    #[test]
    fn download_at_streams_raw_binary_and_rejects_non_streaming_or_non_binary() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Streaming binary succeeds when willStream/willStreamBinary are omitted or true.
        for (idx, reply_body) in [
            json!({"fileLength": 5}),
            json!({"fileLength": 5, "willStream": true, "willStreamBinary": true}),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut peer, mut server) = spawn_peer_pair();
            let t = std::thread::spawn(move || {
                let mut reader = BufReader::new(server.try_clone().unwrap());
                let (op, req) = read_frame(&mut reader);
                assert_eq!(op, 14);
                assert_eq!(req["canStream"], true);
                assert_eq!(req["canStreamBinary"], true);
                Peer::write_frame(&mut server, 0, reply_body).unwrap();
                server.write_all(b"EPUB!").unwrap();
            });
            let out = tmp.path().join(format!("ok_{idx}.epub"));
            peer.download("Book.epub", &out).unwrap();
            t.join().unwrap();
            assert_eq!(std::fs::read(&out).unwrap(), b"EPUB!");
        }

        // 2. Explicit willStream: false or willStreamBinary: false must fail with Unsupported
        //    and never copy protocol framing into the destination file.
        for (idx, reply_body) in [
            json!({"fileLength": 12, "willStream": false, "willStreamBinary": true}),
            json!({"fileLength": 12, "willStream": true, "willStreamBinary": false}),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut peer, mut server) = spawn_peer_pair();
            let t = std::thread::spawn(move || {
                let mut reader = BufReader::new(server.try_clone().unwrap());
                assert_eq!(read_frame(&mut reader).0, 14);
                Peer::write_frame(&mut server, 0, reply_body).unwrap();
                // Simulate a client that would send framed JSON instead of raw binary.
                let _ = Peer::write_frame(&mut server, 0, json!({"fileData": "QUJD"}));
            });
            let out = tmp.path().join(format!("rejected_{idx}.epub"));
            let err = peer.download("Book.epub", &out).unwrap_err();
            t.join().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::Unsupported);
            assert!(
                !out.exists(),
                "unsupported download mode must not write or corrupt destination file"
            );
        }
    }

    #[test]
    fn storage_treats_rejected_or_missing_total_space_as_zero_when_free_space_succeeds() {
        let (mut peer, mut server) = spawn_peer_pair();
        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            // Case 1: TOTAL_SPACE rejected (opcode 20), FREE_SPACE succeeds -> (0, 4096)
            assert_eq!(read_frame(&mut reader).0, 4);
            Peer::write_frame(&mut server, 20, json!({"message": "Unsupported"})).unwrap();
            assert_eq!(read_frame(&mut reader).0, 5);
            Peer::write_frame(&mut server, 0, json!({"free_space_on_device": 4096})).unwrap();

            // Case 2: TOTAL_SPACE omits field, FREE_SPACE succeeds -> (0, 8192)
            assert_eq!(read_frame(&mut reader).0, 4);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
            assert_eq!(read_frame(&mut reader).0, 5);
            Peer::write_frame(&mut server, 0, json!({"free_space_on_device": 8192})).unwrap();

            // Case 3: Both TOTAL_SPACE and FREE_SPACE rejected -> Unsupported + stream alive
            assert_eq!(read_frame(&mut reader).0, 4);
            Peer::write_frame(&mut server, 20, json!({"message": "No total"})).unwrap();
            assert_eq!(read_frame(&mut reader).0, 5);
            Peer::write_frame(&mut server, 20, json!({"message": "No free"})).unwrap();

            // Case 4: Both succeed -> (65536, 12345)
            assert_eq!(read_frame(&mut reader).0, 4);
            Peer::write_frame(&mut server, 0, json!({"total_space_on_device": 65536})).unwrap();
            assert_eq!(read_frame(&mut reader).0, 5);
            Peer::write_frame(&mut server, 0, json!({"free_space_on_device": 12345})).unwrap();
        });

        assert_eq!(peer.storage().unwrap(), (0, 4096));
        assert_eq!(peer.storage().unwrap(), (0, 8192));
        let err = peer.storage().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(
            err.get_ref()
                .is_some_and(|inner| inner.is::<TransferRefused>())
        );
        assert_eq!(peer.storage().unwrap(), (65536, 12345));
        reader_thread.join().unwrap();
    }

    #[test]
    fn partial_reply_survives_a_read_timeout_when_the_service_is_running() {
        let (mut peer, mut server) = spawn_peer_pair();
        server.write_all(b"6[0,").unwrap();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(750));
            server.write_all(b"{}]").unwrap();
        });
        assert_eq!(peer.receive().unwrap(), json!({}));
        sender.join().unwrap();
    }

    #[test]
    fn open_strips_leading_dots_from_accepted_extensions_and_path_lengths() {
        let (client, mut server) = loopback_pair();
        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            assert_eq!(read_frame(&mut reader).0, 9);
            Peer::write_frame(
                &mut server,
                0,
                json!({
                    "versionOK": true,
                    "canStreamBooks": true,
                    "canStreamMetadata": true,
                    "canReceiveBookBinary": true,
                    "maxBookContentPacketLen": 4096,
                    "deviceName": "DotExt",
                    "acceptedExtensions": [".epub", " .TXT ", "epub", "."],
                    "extensionPathLengths": {".epub": 32, ".TXT": 24, ".": 10}
                }),
            )
            .unwrap();
            assert_eq!(read_frame(&mut reader).0, 3);
            Peer::write_frame(&mut server, 0, json!({"device_info": {}})).unwrap();
            assert_eq!(read_frame(&mut reader).0, 1);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
        });

        let peer = Peer::open(client, &LibraryIdentity::default(), "", Arc::default()).unwrap();
        reader_thread.join().unwrap();
        assert_eq!(peer.formats, vec!["epub", "txt"]);
        assert_eq!(peer.path_lengths.get("epub"), Some(&32));
        assert_eq!(peer.path_lengths.get("txt"), Some(&24));
        assert_eq!(peer.path_lengths.len(), 2);
    }

    #[test]
    fn upload_targets_normalizes_separators_and_rejects_traversal() {
        assert_eq!(
            UploadTargets::normalize(r"\Books\Sub\Novel.epub").unwrap(),
            "Books/Sub/Novel.epub"
        );
        for bad in ["", "/", "/.", "/../escape.epub", "Books//Novel.epub"] {
            assert_eq!(
                UploadTargets::normalize(bad).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "input={bad:?}"
            );
        }

        let inventory = [
            json!({"lpath": r"Books\Dune.epub", "uuid": "u1"}),
            json!({"lpath": "/Shelf/Foundation.epub", "uuid": "u2"}),
            json!({"lpath": r"Mix\Dup.epub", "uuid": "u3"}),
            json!({"lpath": "/Mix/dup.epub", "uuid": "u4"}),
        ];
        let mut targets = UploadTargets::from_inventory(inventory.iter());
        assert_eq!(
            targets
                .reserve("Books/Dune.epub", Some("other"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            targets
                .reserve("Shelf/Foundation.epub", Some("other"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            targets
                .reserve("Mix/Dup.epub", Some("u3"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        targets.reserve("Books/Dune.epub", Some("u1")).unwrap();
        assert_eq!(
            targets.acknowledge("Shelf/Foundation.epub").as_deref(),
            Some("/Shelf/Foundation.epub")
        );
    }

    #[test]
    fn update_metadata_ignores_empty_uuid_and_sends_unmodified_library_metadata() {
        let (mut peer, mut server) = spawn_peer_pair();
        peer.formats = vec!["epub".into(), "pdf".into()];
        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            // SEND_BOOKLISTS header (7), two book records (16), then keepalive (12).
            let (op, header) = read_frame(&mut reader);
            assert_eq!(op, 7);
            assert_eq!(header["count"], 2);
            let mut titles = std::collections::BTreeMap::new();
            for _ in 0..2 {
                let (op, msg) = read_frame(&mut reader);
                assert_eq!(op, 16);
                let lpath = msg["data"]["lpath"].as_str().unwrap().to_owned();
                let title = msg["data"]["title"].as_str().unwrap().to_owned();
                titles.insert(lpath, title);
            }
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 12);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
            titles
        });

        let mut cache = BookCache::default();
        cache.insert(
            "Empty.epub",
            json!({"lpath": "Empty.epub", "title": "Untouched", "authors": ["A"], "uuid": ""}),
        );
        cache.insert(
            "Dune.epub",
            json!({"lpath": "Dune.epub", "title": "Old", "authors": ["Frank"], "uuid": "u-dune"}),
        );
        cache.insert(
            "Dune.pdf",
            json!({"lpath": "Dune.pdf", "title": "Old", "authors": ["Frank"], "uuid": "u-dune"}),
        );

        let empty_book = TransferBook {
            file: std::path::PathBuf::new(),
            format: String::new(),
            metadata: json!({"title": "Blank", "authors": ["B"], "uuid": "   "}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        assert!(
            peer.update_metadata(&empty_book, &mut cache)
                .unwrap()
                .is_none()
        );

        let dune = TransferBook {
            file: std::path::PathBuf::new(),
            format: String::new(),
            metadata: json!({"title": "Dune", "authors": ["Frank"], "uuid": "u-dune"}),
            plugboards: json!({
                "epub": {"SMART_DEVICE_APP": [["EPUB: {title}", "title"]]},
                "pdf": {"SMART_DEVICE_APP": [["PDF: {title}", "title"]]}
            }),
            stored: Default::default(),
            template_fields: Default::default(),
        };
        peer.update_metadata(&dune, &mut cache).unwrap().unwrap();
        let sent = reader_thread.join().unwrap();
        assert_eq!(sent.get("Dune.epub").map(String::as_str), Some("Dune"));
        assert_eq!(sent.get("Dune.pdf").map(String::as_str), Some("Dune"));
        assert_eq!(cache.books["Empty.epub"]["title"], "Untouched");
    }

    #[test]
    fn upload_batch_embeds_plugboard_in_streamed_file_while_wire_metadata_stays_unmodified() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("harbour.epub");
        std::fs::write(
            &src,
            include_bytes!("../../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();

        let (mut peer, mut server) = spawn_peer_pair();
        peer.uuid_filenames = true;
        let recv_dir = tmp.path().to_path_buf();
        let reader_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(server.try_clone().unwrap());
            // FREE_SPACE (5)
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 5);
            Peer::write_frame(&mut server, 0, json!({"free_space_on_device": 100_000_000}))
                .unwrap();
            // SEND_BOOK (8) + raw binary bytes
            let (op, send_book) = read_frame(&mut reader);
            assert_eq!(op, 8);
            let wire_title = send_book["metadata"]["title"].as_str().unwrap().to_owned();
            let len = send_book["length"].as_u64().unwrap() as usize;
            let mut bytes = vec![0u8; len];
            reader.read_exact(&mut bytes).unwrap();
            let received = recv_dir.join("received.epub");
            std::fs::write(&received, &bytes).unwrap();
            // SEND_BOOKLISTS (7), SEND_BOOK_METADATA (16), NOOP (12)
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 7);
            let (op, list_msg) = read_frame(&mut reader);
            assert_eq!(op, 16);
            let list_title = list_msg["data"]["title"].as_str().unwrap().to_owned();
            let (op, _) = read_frame(&mut reader);
            assert_eq!(op, 12);
            Peer::write_frame(&mut server, 0, json!({})).unwrap();
            (wire_title, list_title, received)
        });

        let mut cache = BookCache::default();
        let book = TransferBook {
            file: src,
            format: "epub".into(),
            metadata: json!({
                "title": "Harbour Ledger",
                "authors": ["Ada"],
                "uuid": "wireless-pb-uuid"
            }),
            plugboards: json!({
                "epub": {"SMART_DEVICE_APP": [["WIRE_PB: {title}", "title"]]}
            }),
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let books = peer.upload_batch(vec![book], &mut cache).unwrap();
        let (wire_title, list_title, received) = reader_thread.join().unwrap();
        assert_eq!(wire_title, "Harbour Ledger");
        assert_eq!(list_title, "Harbour Ledger");
        assert_eq!(books[0].title, "Harbour Ledger");
        let embedded = bindery_formats::read_metadata(&received).unwrap();
        assert_eq!(embedded.title, "WIRE_PB: Harbour Ledger");
    }

    #[test]
    fn update_metadata_excludes_stale_padded_uuid_from_collections() {
        folder::run_in_isolated_config(
            "wireless::peer::tests::update_metadata_excludes_stale_padded_uuid_from_collections",
            "BINDERY_PEER_PADDED_UUID_CHILD",
            |cfg| {
                std::fs::write(
                    cfg.join("global.py.json"),
                    r#"{"manage_device_metadata":"on_connect"}"#,
                )
                .unwrap();
                let mut extras = vec![Value::Null; 18];
                extras[8] = json!("tags");
                std::fs::write(
                    cfg.join(super::super::preferences::FILE),
                    serde_json::to_vec(&json!({"extra_customization": extras})).unwrap(),
                )
                .unwrap();

                let (mut peer, mut server) = spawn_peer_pair();
                let reader_thread = std::thread::spawn(move || {
                    let mut reader = BufReader::new(server.try_clone().unwrap());
                    let (op, header) = read_frame(&mut reader);
                    assert_eq!(op, 7);
                    assert_eq!(header["count"], 1);
                    let (op, _) = read_frame(&mut reader);
                    assert_eq!(op, 16);
                    let (op, _) = read_frame(&mut reader);
                    assert_eq!(op, 12);
                    Peer::write_frame(&mut server, 0, json!({})).unwrap();
                    header["collections"].clone()
                });

                let mut cache = BookCache::default();
                cache.insert(
                    "Dune.epub",
                    json!({
                        "lpath": "Dune.epub",
                        "title": "Dune",
                        "authors": ["Frank"],
                        "uuid": " u-dune ",
                        "tags": ["OldTag"],
                        "device_collections": ["OldTag"]
                    }),
                );
                let updated = TransferBook {
                    file: std::path::PathBuf::new(),
                    format: "epub".into(),
                    metadata: json!({
                        "title": "Dune",
                        "authors": ["Frank"],
                        "uuid": "u-dune",
                        "tags": ["NewTag"]
                    }),
                    plugboards: Value::Null,
                    stored: Default::default(),
                    template_fields: Default::default(),
                };
                peer.update_metadata(&updated, &mut cache).unwrap().unwrap();
                let collections = reader_thread.join().unwrap();
                assert_eq!(collections["NewTag"], json!(["Dune.epub"]));
                assert!(collections.get("OldTag").is_none());
                assert_eq!(
                    cache.books["Dune.epub"]["device_collections"],
                    json!(["NewTag"])
                );
            },
        );
    }

    #[test]
    fn upload_batch_lpath_redirect_removes_old_cache_entry_and_preserves_collections() {
        folder::run_in_isolated_config(
            "wireless::peer::tests::upload_batch_lpath_redirect_removes_old_cache_entry_and_preserves_collections",
            "BINDERY_PEER_LPATH_REDIRECT_CHILD",
            |cfg| {
                std::fs::write(
                    cfg.join("global.py.json"),
                    r#"{"manage_device_metadata":"manual"}"#,
                )
                .unwrap();
                let mut extras = vec![Value::Null; 18];
                extras[17] = json!(true); // ignore free space
                std::fs::write(
                    cfg.join(super::super::preferences::FILE),
                    serde_json::to_vec(&json!({"extra_customization": extras})).unwrap(),
                )
                .unwrap();

                let dir = tempfile::tempdir().unwrap();
                let file1 = dir.path().join("dune.epub");
                std::fs::write(&file1, b"dune-bytes").unwrap();
                let file2 = dir.path().join("other.epub");
                std::fs::write(&file2, b"other-bytes").unwrap();

                let (mut peer, mut server) = spawn_peer_pair();
                peer.ack = true;
                let reader_thread = std::thread::spawn(move || {
                    let mut reader = BufReader::new(server.try_clone().unwrap());
                    // Book 1: requested at Books/Dune.epub -> reader redirects to Shelf/Dune-Renamed.epub
                    let (op, b1) = read_frame(&mut reader);
                    assert_eq!(op, 8);
                    assert_eq!(b1["lpath"], "Books/Dune.epub");
                    Peer::write_frame(&mut server, 0, json!({"lpath": "Shelf/Dune-Renamed.epub"}))
                        .unwrap();
                    let mut buf = vec![0u8; b1["length"].as_u64().unwrap() as usize];
                    reader.read_exact(&mut buf).unwrap();

                    // Book 2: reader redirects onto the now-freed Books/Dune.epub path!
                    let (op, b2) = read_frame(&mut reader);
                    assert_eq!(op, 8);
                    Peer::write_frame(&mut server, 0, json!({"lpath": "Books/Dune.epub"})).unwrap();
                    let mut buf2 = vec![0u8; b2["length"].as_u64().unwrap() as usize];
                    reader.read_exact(&mut buf2).unwrap();

                    // SEND_BOOKLISTS (7) + 2 metadata frames (16) + NOOP (12)
                    let (op, header) = read_frame(&mut reader);
                    assert_eq!(op, 7);
                    assert_eq!(header["count"], 2);
                    for _ in 0..2 {
                        let (op, _) = read_frame(&mut reader);
                        assert_eq!(op, 16);
                    }
                    let (op, _) = read_frame(&mut reader);
                    assert_eq!(op, 12);
                    Peer::write_frame(&mut server, 0, json!({})).unwrap();
                });

                let mut cache = BookCache::default();
                cache.insert(
                    "Books/Dune.epub",
                    json!({
                        "lpath": "Books/Dune.epub",
                        "title": "Dune",
                        "authors": ["Frank Herbert"],
                        "uuid": "u-dune",
                        "device_collections": ["Favorites"]
                    }),
                );

                let book1 = TransferBook {
                    file: file1,
                    format: "epub".into(),
                    metadata: json!({
                        "title": "Dune",
                        "authors": ["Frank Herbert"],
                        "uuid": "u-dune"
                    }),
                    plugboards: Value::Null,
                    stored: Default::default(),
                    template_fields: Default::default(),
                };
                let book2 = TransferBook {
                    file: file2,
                    format: "epub".into(),
                    metadata: json!({
                        "title": "Other",
                        "authors": ["Author Two"],
                        "uuid": "u-other"
                    }),
                    plugboards: Value::Null,
                    stored: Default::default(),
                    template_fields: Default::default(),
                };

                let listed = peer.upload_batch(vec![book1, book2], &mut cache).unwrap();
                reader_thread.join().unwrap();

                assert_eq!(listed.len(), 2);
                assert_eq!(cache.books.len(), 2);
                assert_eq!(
                    cache.books["Shelf/Dune-Renamed.epub"]["uuid"],
                    json!("u-dune")
                );
                assert_eq!(
                    cache.books["Shelf/Dune-Renamed.epub"]["device_collections"],
                    json!(["Favorites"])
                );
                assert_eq!(cache.books["Books/Dune.epub"]["uuid"], json!("u-other"));
            },
        );
    }

    #[test]
    fn synchronize_without_library_root_still_sends_closing_booklists_and_collections() {
        folder::run_in_isolated_config(
            "wireless::peer::tests::synchronize_without_library_root_still_sends_closing_booklists_and_collections",
            "BINDERY_PEER_NO_ROOT_SYNC_CHILD",
            |cfg| {
                std::fs::write(
                    cfg.join("global.py.json"),
                    r#"{"manage_device_metadata":"manual"}"#,
                )
                .unwrap();
                let mut extras = vec![Value::Null; 18];
                extras[8] = json!("tags");
                std::fs::write(
                    cfg.join(super::super::preferences::FILE),
                    serde_json::to_vec(&json!({"extra_customization": extras})).unwrap(),
                )
                .unwrap();

                let (mut peer, mut server) = spawn_peer_pair();
                assert!(peer.sync.root.is_none());
                let reader_thread = std::thread::spawn(move || {
                    let mut reader = BufReader::new(server.try_clone().unwrap());
                    let (op, header) = read_frame(&mut reader);
                    assert_eq!(op, 7);
                    assert_eq!(header["count"], 0);
                    let (op, _) = read_frame(&mut reader);
                    assert_eq!(op, 12);
                    Peer::write_frame(&mut server, 0, json!({})).unwrap();
                    header["collections"].clone()
                });

                let mut inventory = vec![json!({
                    "lpath": "Dune.epub",
                    "title": "Dune",
                    "authors": ["Frank Herbert"],
                    "uuid": "u-dune",
                    "tags": ["SciFi"],
                    "device_collections": ["SciFi"]
                })];
                peer.synchronize(&mut inventory, false).unwrap();
                let collections = reader_thread.join().unwrap();
                assert_eq!(collections["SciFi"], json!(["Dune.epub"]));
            },
        );
    }

    #[test]
    fn eject_on_silent_peer_does_not_overshoot_timeout() {
        let (mut peer, _server) = spawn_peer_pair();
        let started = Instant::now();
        peer.eject();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(800),
            "Peer::eject() took {elapsed:?}, exceeding 500ms budget"
        );
    }
}
