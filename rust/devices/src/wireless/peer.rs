use super::LibraryIdentity;
use crate::{DeviceBook, EXTENSIONS, TransferBook, folder};
use base64::Engine;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const MAX_FRAME: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct BookCache {
    device: String,
    books: std::collections::HashMap<String, Value>,
}

pub(super) struct Peer {
    input: BufReader<TcpStream>,
    pub name: String,
    pub formats: Vec<String>,
    ack: bool,
    cover_width: Option<u32>,
    cover_height: u32,
    use_cache: bool,
    device_id: String,
}

impl Peer {
    pub fn open(stream: TcpStream, library: &LibraryIdentity, password: &str) -> io::Result<Self> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(45)))?;
        stream.set_write_timeout(Some(Duration::from_secs(45)))?;
        let mut peer = Self {
            input: BufReader::new(stream),
            name: String::new(),
            formats: vec![],
            ack: false,
            cover_width: None,
            cover_height: 160,
            use_cache: false,
            device_id: String::new(),
        };
        let challenge = if password.is_empty() {
            String::new()
        } else {
            Uuid::new_v4().to_string()
        };
        let expected = format!(
            "{:x}",
            Sha1::digest(format!("{password}{challenge}").as_bytes())
        );
        let info=peer.call(9,json!({"serverProtocolVersion":1,"validExtensions":&*EXTENSIONS,"passwordChallenge":challenge,
            "currentLibraryName":library.name,"currentLibraryUUID":library.uuid,"pubdateFormat":"MMM yyyy","timestampFormat":"dd MMM yyyy","lastModifiedFormat":"dd MMM yyyy","calibre_version":[9,20,0],"canSupportUpdateBooks":true,"canSupportLpathChanges":true}))?;
        if ![
            "versionOK",
            "canStreamBooks",
            "canStreamMetadata",
            "canReceiveBookBinary",
            "canDeleteMultipleBooks",
        ]
        .iter()
        .all(|key| info[key].as_bool() == Some(true))
            || info["maxBookContentPacketLen"].as_u64().unwrap_or(0) == 0
        {
            return Err(io::Error::other(
                "The reader does not support calibre wireless protocol version 1",
            ));
        }
        if !password.is_empty() && info["passwordHash"].as_str() != Some(expected.as_str()) {
            peer.call(17,json!({"messageKind":1, "currentLibraryName":library.name,"currentLibraryUUID":library.uuid}))?;
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Wireless password rejected",
            ));
        }
        peer.name = info["deviceName"]
            .as_str()
            .or(info["deviceKind"].as_str())
            .unwrap_or("Wireless reader")
            .into();
        peer.cover_height = info["coverHeight"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(160);
        peer.cover_width = info["coverWidth"].as_f64().map(|v| v as u32);
        peer.ack = info["canSendOkToSendbook"] == true;
        peer.use_cache = info["canUseCachedMetadata"] == true && info["cacheUsesLpaths"] == true;
        peer.formats = info["acceptedExtensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_lowercase)
            .collect();
        if peer.formats.is_empty() {
            peer.formats = EXTENSIONS.clone();
        }
        let mut drive = peer.call(3, json!({}))?["device_info"].clone();
        if !drive.is_object() {
            drive = json!({});
        }
        if !drive["device_store_uuid"].is_string() {
            drive["device_store_uuid"] = json!(Uuid::new_v4().to_string());
        }
        if !drive["device_name"].is_string() {
            drive["device_name"] = json!(peer.name);
        }
        drive["location_code"] = json!("main");
        drive["last_library_uuid"] = json!(library.uuid);
        drive["calibre_version"] = json!("9.20.0");
        drive["prefix"] = json!("");
        drive["date_last_connected"] = json!(chrono::Utc::now().to_rfc3339());
        peer.device_id = drive["device_store_uuid"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        peer.call(1, drive)?;
        if info["canAcceptLibraryInfo"] == true {
            let fields: Value =
                serde_json::from_str(include_str!("../../data/field_metadata.json"))?;
            peer.call(19,json!({"libraryName":library.name,"libraryUuid":library.uuid,"fieldMetadata":fields,"otherInfo":{"id_link_rules":{}}}))?;
        }
        Ok(peer)
    }
    fn write(&mut self, code: u8, body: Value) -> io::Result<()> {
        let bytes = serde_json::to_vec(&(code, body))?;
        let dst = self.input.get_mut();
        write!(dst, "{}", bytes.len())?;
        dst.write_all(&bytes)
    }
    fn receive(&mut self) -> io::Result<Value> {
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
        if code != 0 {
            return Err(io::Error::other(
                body["message"]
                    .as_str()
                    .unwrap_or("Reader rejected the request"),
            ));
        }
        Ok(body)
    }
    fn call(&mut self, code: u8, body: Value) -> io::Result<Value> {
        self.write(code, body)?;
        self.receive()
    }
    pub fn keepalive(&mut self) -> io::Result<()> {
        self.call(12, json!({}))?;
        Ok(())
    }
    pub fn books(&mut self, cache: &mut BookCache) -> io::Result<Vec<DeviceBook>> {
        if cache.device != self.device_id {
            cache.device = self.device_id.clone();
            cache.books.clear();
        }
        let count=self.call(6,json!({"canStream":true,"canScan":true,"willUseCachedMetadata":self.use_cache,"supportsSync":false,"canSupportBookFormatSync":false}))?["count"].as_u64().ok_or_else(||io::Error::other("Reader omitted book count"))?;
        if count > 1_000_000 {
            return Err(io::Error::other("Reader reported too many books"));
        }
        let mut metadata = Vec::new();
        if self.use_cache {
            let mut missing = Vec::new();
            for _ in 0..count {
                let index = self.receive()?;
                let known = index["lpath"]
                    .as_str()
                    .and_then(|path| cache.books.get(path));
                if let Some(book) = known.filter(|book| {
                    book["uuid"] == index["uuid"] && book["last_modified"] == index["last_modified"]
                }) {
                    metadata.push(book.clone());
                } else {
                    missing.push(
                        index
                            .get("priKey")
                            .ok_or_else(|| io::Error::other("Reader omitted book cache key"))?
                            .clone(),
                    );
                }
            }
            self.write(12, json!({"count":missing.len()}))?;
            for key in &missing {
                self.write(12, json!({"priKey":key}))?;
            }
            for _ in missing {
                metadata.push(self.receive()?);
            }
        } else {
            for _ in 0..count {
                metadata.push(self.receive()?);
            }
        }
        let books = metadata
            .iter()
            .map(DeviceBook::from_metadata)
            .collect::<io::Result<Vec<_>>>()?;
        cache.books = books
            .iter()
            .zip(metadata)
            .map(|(b, m)| (b.path.clone(), m))
            .collect();
        Ok(books)
    }
    pub fn upload(&mut self, book: TransferBook) -> io::Result<String> {
        let mut path = folder::default_name(&book)?;
        let prepared = book.prepared()?;
        let mut file = File::open(&prepared.path)?;
        let len = file.metadata()?.len();
        let mut metadata = book.metadata;
        if let Ok(Some(cover)) =
            crate::covers::thumbnail(&book.file, self.cover_width, self.cover_height, 75)
        {
            metadata["thumbnail"] = json!([
                cover.width,
                cover.height,
                base64::engine::general_purpose::STANDARD.encode(&cover.jpeg)
            ]);
        }
        metadata["lpath"] = json!(path);
        metadata["size"] = json!(len);
        self.write(8,json!({"lpath":path,"length":len,"metadata":metadata,"thisBook":0,"totalBooks":1,"willStreamBooks":true,"willStreamBinary":true,"wantsSendOkToSendbook":self.ack,"canSupportLpathChanges":true}))?;
        if self.ack {
            let ack = self.receive()?;
            if let Some(changed) = ack["lpath"].as_str() {
                path = changed.to_string();
            }
        }
        if io::copy(&mut (&mut file).take(len), self.input.get_mut())? != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Book file changed during transfer",
            ));
        }
        metadata["lpath"] = json!(path);
        self.write(
            7,
            json!({"count":1,"collections":{},"willStreamMetadata":true,"supportsSync":false}),
        )?;
        self.write(
            16,
            json!({"index":0,"count":1,"data":metadata,"supportsSync":false}),
        )?;
        self.keepalive()?;
        Ok(path)
    }
    pub fn download(&mut self, lpath: &str, output: &Path) -> io::Result<()> {
        let parent = output
            .parent()
            .ok_or_else(|| io::Error::other("Select a destination file"))?;
        let mut file = NamedTempFile::new_in(parent)?;
        let length=self.call(14,json!({"lpath":lpath,"position":0,"thisBook":0,"totalBooks":1,"canStream":true,"canStreamBinary":true}))?["fileLength"].as_u64().ok_or_else(||io::Error::other("Reader omitted the file length"))?;
        if io::copy(&mut (&mut self.input).take(length), &mut file)? != length {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Reader disconnected before the transfer finished",
            ));
        }
        file.as_file().sync_all()?;
        file.persist(output)?;
        Ok(())
    }
    pub fn delete(&mut self, path: &str) -> io::Result<()> {
        self.call(13, json!({"lpaths":[path]}))?;
        self.receive()?;
        Ok(())
    }
}
