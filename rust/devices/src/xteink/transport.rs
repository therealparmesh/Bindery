//! Stock X4 PC Transfer. Pin the address that identified the card and verify
//! every completed upload by reading the entire file back from the reader.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket},
    path::Path,
    time::Duration,
};
use unicase::UniCase;
use unicode_normalization::UnicodeNormalization;

const ADDRESS_ERROR: &str = "Enter the local address shown on the reader, for example 192.168.3.3.";
pub fn address(input: &str) -> io::Result<(String, u16)> {
    let input = input.trim();
    let bare = match input.split_once("://") {
        Some((scheme, authority)) if scheme.eq_ignore_ascii_case("http") => authority,
        None => input,
        _ => return Err(io::Error::other(ADDRESS_ERROR)),
    };
    let bare = bare.strip_suffix('/').unwrap_or(bare);
    // A single root slash is permitted. Embedded paths, credentials, percent
    // escapes, fragments and other schemes do not describe a PC Transfer host.
    if input.ends_with("//")
        || bare.is_empty()
        || !bare
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-[]".contains(&b))
    {
        return Err(io::Error::other(ADDRESS_ERROR));
    }
    let authority: ureq::http::uri::Authority =
        bare.parse().map_err(|_| io::Error::other(ADDRESS_ERROR))?;
    let host = authority.host();
    let port = match bare.strip_prefix(host).unwrap_or("") {
        "" | ":" => 80,
        p => p
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p != 0)
            .ok_or_else(|| io::Error::other("Use a port between 1 and 65535."))?,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Ok((host.to_ascii_lowercase(), port))
}

fn valid_name(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && !s
            .bytes()
            .any(|b| b < 0x20 || matches!(b, b'/' | b'\\' | 0x7f))
}
pub fn folder_path(s: &str) -> io::Result<String> {
    let s = s.trim().trim_end_matches('/');
    if s.is_empty() {
        return Ok("/".into());
    }
    if !s.starts_with('/') || !s[1..].split('/').all(|x| valid_name(x) && !x.contains('"')) {
        return Err(io::Error::other(
            "Use an absolute folder path, for example /Books.",
        ));
    }
    Ok(s.to_owned())
}
pub fn filename_with_ext(s: &str, ext: &str) -> String {
    let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let ext = if ext.is_empty() { "epub" } else { ext.as_str() };
    let mut value: String = s
        .nfc()
        .map(|c| {
            if c <= '\u{1f}' || "<>:\"/\\|?*\u{7f}".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut end = value.len().min(180);
    while !value.is_char_boundary(end) {
        end -= 1
    }
    value.truncate(end);
    let v = value.trim().trim_end_matches(['.', ' ']);
    let v = if v.is_empty() { "Untitled" } else { v };
    let stem = v.split('.').next().unwrap_or(v);
    let reserved = crate::folder::is_windows_reserved_stem(stem);
    format!("{}{v}.{ext}", if reserved { "_" } else { "" })
}
pub(super) fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}
fn quote(s: &str, slash: bool) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (slash && b == b'/') {
            out.push(b as char)
        } else {
            write!(out, "%{b:02X}").unwrap()
        }
    }
    out
}
fn agent(seconds: u64) -> ureq::Agent {
    let timeout = Some(Duration::from_secs(seconds));
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_connect(timeout)
        .timeout_recv_response(timeout)
        .timeout_recv_body(timeout)
        .timeout_send_body(timeout)
        .build()
        .into()
}
fn checked(
    resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> io::Result<ureq::http::Response<ureq::Body>> {
    let resp = resp.map_err(io::Error::other)?;
    if resp.status().is_success() {
        Ok(resp)
    } else {
        Err(io::Error::other(format!(
            "Reader returned HTTP {}",
            resp.status()
        )))
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub size: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Reader {
    peer: SocketAddr,
    pub identity: String,
    pub status: Value,
}
impl Reader {
    pub fn find(endpoint: &str) -> io::Result<Self> {
        if !endpoint.trim().is_empty() {
            return Self::connect(endpoint);
        }
        if let Ok(reader) = Self::connect("e-paper.local") {
            return Ok(reader);
        }
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0")
            && socket.connect("192.168.3.3:80").is_ok()
            && let Ok(local) = socket.local_addr()
            && let IpAddr::V4(ip) = local.ip()
            && ip.octets()[..3] == [192, 168, 3]
        {
            return Self::connect("192.168.3.3");
        }
        Err(io::Error::other(
            "Open PC Transfer on the X4 and enter its address if discovery fails.",
        ))
    }
    fn connect(endpoint: &str) -> io::Result<Self> {
        let (host, port) = address(endpoint)?;
        let mut err = io::Error::other(format!("No address found for {host}"));
        for peer in (host.as_str(), port).to_socket_addrs()? {
            let reader = Self {
                peer,
                identity: String::new(),
                status: Value::Null,
            };
            match reader.identify(3) {
                Ok((identity, status)) => {
                    return Ok(Self {
                        identity,
                        status,
                        ..reader
                    });
                }
                Err(e) => err = e,
            }
        }
        Err(err)
    }
    fn url(&self, route: &str) -> String {
        format!("http://{}{route}", self.peer)
    }
    fn response(&self, method: &str, path: &str, timeout: u64) -> io::Result<Vec<u8>> {
        let a = agent(timeout);
        let req = if method == "DELETE" {
            a.delete(self.url(path))
        } else {
            a.get(self.url(path))
        };
        let mut response = checked(req.call())?;
        let mut data = vec![];
        response
            .body_mut()
            .as_reader()
            .take(4 * 1024 * 1024 + 1)
            .read_to_end(&mut data)?;
        if data.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other("Reader response exceeds 4 MiB."));
        }
        Ok(data)
    }
    fn identify(&self, timeout: u64) -> io::Result<(String, Value)> {
        let status = self
            .response("GET", "/status", timeout)
            .ok()
            .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
            .filter(Value::is_object)
            .unwrap_or_default();
        if status.get("type").is_some()
            && let Some(ok) = status.get("isOk")
        {
            if !(ok.as_bool() == Some(true)
                || ok.as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")))
            {
                return Err(io::Error::other(
                    "The reader reports that its storage is unavailable.",
                ));
            }
            if let Some(id) = status.get("id").and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) if n.as_i64() != Some(0) => Some(n.to_string()),
                _ => None,
            }) {
                return Ok((id, status));
            }
        }
        let data = self.response("GET", "/Read_info", timeout)?;
        let info = String::from_utf8_lossy(&data);
        if info.contains("Version:") && info.contains("STA-MAC:") {
            for (i, _) in info.match_indices("ID:") {
                if info[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c == '_' || c.is_alphanumeric())
                {
                    continue;
                }
                let mut tail = info[i + 3..].trim_start();
                for stop in ["STA-MAC:", "AP-MAC:", "Version:"] {
                    tail = tail.split_once(stop).map_or(tail, |p| p.0)
                }
                let id = tail
                    .split(|c: char| c == '<' || c.is_whitespace())
                    .next()
                    .unwrap_or("");
                if !id.is_empty() {
                    return Ok((id.to_owned(), status));
                }
            }
        }
        Err(io::Error::other(
            "This address did not identify a stock XTEINK file manager.",
        ))
    }
    pub fn check(&self, timeout: u64) -> io::Result<()> {
        if self.identify(timeout)?.0 != self.identity {
            return Err(io::Error::other(
                "The reader at this address changed. Reconnect before continuing.",
            ));
        }
        Ok(())
    }
    pub fn files(&self, directory: &str) -> io::Result<Vec<Entry>> {
        let route = format!("/list?dir={}", quote(&join(directory, ""), false));
        let data = self.response("GET", &route, 12)?;
        let values: Vec<Value> = serde_json::from_slice(&data).map_err(io::Error::other)?;
        Ok(values
            .into_iter()
            .filter_map(|v| {
                let name = v["name"].as_str().filter(|s| valid_name(s))?;
                let folder = match v["type"].as_str() {
                    Some("dir") => true,
                    Some("file") => false,
                    _ => return None,
                };
                let size = v["size"].as_u64().or_else(|| {
                    v["size"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|s| s.parse().ok())
                });
                Some(Entry {
                    name: name.to_owned(),
                    folder,
                    size,
                })
            })
            .collect())
    }
    pub(super) fn lookup(&self, directory: &str, name: &str) -> io::Result<Option<Entry>> {
        let entries = self.files(directory)?;
        Ok(entries
            .iter()
            .find(|v| v.name == name)
            .or_else(|| {
                entries
                    .iter()
                    .find(|v| UniCase::new(v.name.as_str()) == UniCase::new(name))
            })
            .cloned())
    }
    pub(super) fn download(
        &self,
        path: &str,
        expected: Option<u64>,
        out: &mut dyn Write,
    ) -> io::Result<[u8; 32]> {
        Ok(self.read_hash(path, expected, out)?.finalize().into())
    }
    fn read_hash(
        &self,
        path: &str,
        expected: Option<u64>,
        out: &mut dyn Write,
    ) -> io::Result<Sha256> {
        let mut resp = checked(agent(90).get(self.url(&quote(path, true))).call())?;
        let content = resp.body().content_length();
        let mut input = resp.body_mut().as_reader();
        let mut hash = Sha256::new();
        let mut buf = [0; 65536];
        let mut n = 0u64;
        loop {
            let size = input.read(&mut buf)?;
            if size == 0 {
                break;
            }
            n += size as u64;
            hash.update(&buf[..size]);
            out.write_all(&buf[..size])?;
        }
        if expected.is_some_and(|v| n != v) || content.is_some_and(|v| n != v) {
            return Err(io::Error::other(format!("Incomplete read of {path}.")));
        }
        Ok(hash)
    }
    fn post_upload(&self, path: &str, file: &mut File, size: u64) -> io::Result<()> {
        file.rewind()?;
        let boundary = uuid::Uuid::new_v4().simple().to_string();
        let head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"data\"; filename=\"{path}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
        let length = size + head.len() as u64 + tail.len() as u64;
        let mut body = io::Cursor::new(head)
            .chain(file)
            .chain(io::Cursor::new(tail));
        checked(
            agent(90)
                .post(self.url("/edit"))
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("Content-Length", length.to_string())
                .send(ureq::SendBody::from_reader(&mut body)),
        )
        .map(|_| ())
        .map_err(|e| {
            io::Error::other(format!(
                "Transfer to {path} failed. Check the reader before retrying. {e}"
            ))
        })
    }
    fn write_and_verify(
        &self,
        dir: &str,
        name: &str,
        file: &mut File,
        size: u64,
        digest: &[u8; 32],
    ) -> io::Result<Option<String>> {
        let path = join(dir, name);
        self.post_upload(&path, file, size)?;
        for delay in [0, 300, 800] {
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            if let Some(entry) = self.lookup(dir, name)?
                && !entry.folder
                && entry.size.is_none_or(|s| s == size)
                && self
                    .download(&join(dir, &entry.name), Some(size), &mut io::sink())
                    .is_ok_and(|actual| actual == *digest)
            {
                return Ok(Some(entry.name));
            }
        }
        Ok(None)
    }
    /// A raw file has no book identity and can only create a new destination.
    pub fn upload(&self, directory: &str, name: &str, source: &Path) -> io::Result<u64> {
        Ok(self.upload_book(directory, name, source, None, None)?.1)
    }

    /// X4 firmware exposes names and sizes but no UUIDs. Only a matching
    /// entry in this reader's catalogue can authorize an update.
    pub fn upload_book(
        &self,
        directory: &str,
        name: &str,
        source: &Path,
        incoming: Option<&str>,
        cached: Option<&Value>,
    ) -> io::Result<(String, u64)> {
        self.upload_checked(directory, name, source, incoming, cached)
            .map(|(_, name, size, _)| (name, size))
    }

    pub(super) fn upload_checked(
        &self,
        directory: &str,
        name: &str,
        source: &Path,
        incoming: Option<&str>,
        cached: Option<&Value>,
    ) -> io::Result<(String, String, u64, String)> {
        let dir = folder_path(directory)?;
        if !valid_name(name) || name.contains('"') {
            return Err(io::Error::other("Invalid destination filename."));
        }
        let mut file = File::open(source)?;
        let size = file.metadata()?.len();
        if size == 0 {
            return Err(io::Error::other("The library file is empty."));
        }
        let dir = if dir == "/" {
            dir
        } else {
            let mut cur = String::from("/");
            for part in dir[1..].split('/') {
                let Some(found) = self.lookup(&cur, part)?.filter(|e| e.folder) else {
                    return Err(io::Error::other(format!(
                        "Destination folder does not exist on the reader: {dir}"
                    )));
                };
                cur = join(&cur, &found.name);
            }
            cur
        };
        let path = join(&dir, name);
        let existing = self.lookup(&dir, name)?;
        let mut appended = if let Some(ref existing) = existing {
            if existing.folder {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{path} already exists as a folder on the reader."),
                ));
            }
            let existing_uuid = cached
                .filter(|row| {
                    existing
                        .size
                        .is_none_or(|size| row["size"].as_u64() == Some(size))
                })
                .and_then(|row| row["uuid"].as_str());
            crate::require_same_book(&path, incoming, existing_uuid)?;
            Some(self.read_hash(
                &join(&dir, &existing.name),
                cached.and_then(|row| row["size"].as_u64()),
                &mut io::sink(),
            )?)
        } else {
            None
        };
        let original = appended.clone().map(|h| <[u8; 32]>::from(h.finalize()));
        // Older catalogues have only the size. For new sends we can also
        // recognize a different file of the same length without another GET.
        if let Some(original) = &original
            && let Some(saved) = cached.and_then(|row| row.get("sha256"))
            && saved != &super::hex(original)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "Skipped {path}. The file on the reader has changed since the last transfer."
                ),
            ));
        }
        let mut digest = Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
            if let Some(hash) = &mut appended {
                hash.update(&buf[..n]);
            }
        }
        if file.stream_position()? != size {
            return Err(io::Error::other("The book size changed during transfer."));
        }
        let digest: [u8; 32] = digest.finalize().into();
        let verified = |name| (dir.clone(), name, size, super::hex(&digest));
        if original == Some(digest) && existing.as_ref().is_some_and(|e| e.name == name) {
            crate::diag::record(
                "xteink",
                "upload_unchanged",
                format_args!("path={} bytes={size}", crate::diag::quote(&path)),
            );
            return Ok(verified(name.to_owned()));
        }
        if let Some(actual_name) = self.write_and_verify(&dir, name, &mut file, size, &digest)? {
            if let (Some(old), Some(original)) = (&existing, original)
                && old.name != name
            {
                let entries = self.files(&dir)?;
                if entries.iter().any(|e| e.name == name && !e.folder)
                    && entries.contains(old)
                    && self
                        .download(&join(&dir, &old.name), old.size, &mut io::sink())
                        .is_ok_and(|bytes| bytes == original)
                {
                    let _ = self.delete(&dir, old);
                }
            }
            return Ok(verified(actual_name));
        }
        // A stale or failed readback is not permission to delete the original.
        // Retry only after confirming the exact old bytes followed by our upload.
        let unverified = || {
            io::Error::other(format!(
                "Could not verify {path} on the reader. Check it before retrying."
            ))
        };
        if let (Some(appended), Some(original)) = (appended, original)
            && let Some(current) = self.lookup(&dir, name)?
            && !current.folder
        {
            crate::diag::record(
                "xteink",
                "upload_append_retry",
                format_args!("path={} bytes={size}", crate::diag::quote(&path)),
            );
            let mut backup = tempfile::NamedTempFile::new()?;
            if self.download(&join(&dir, &current.name), current.size, &mut backup)?
                != <[u8; 32]>::from(appended.finalize())
            {
                return Err(unverified());
            }
            // Keep just the original prefix before the destructive retry.
            let old_size = backup
                .stream_position()?
                .checked_sub(size)
                .ok_or_else(unverified)?;
            backup.as_file().set_len(old_size)?;
            backup.as_file().sync_all()?;
            let retry = self
                .delete(&dir, &current)
                .and_then(|()| self.write_and_verify(&dir, name, &mut file, size, &digest))
                .and_then(|actual| actual.ok_or_else(unverified));
            return retry.map(verified).map_err(|e| {
                self.restore_original(&dir, &current.name, backup, old_size, &original, e)
            });
        }
        Err(unverified())
    }

    fn restore_original(
        &self,
        dir: &str,
        name: &str,
        mut backup: tempfile::NamedTempFile,
        size: u64,
        digest: &[u8; 32],
        error: io::Error,
    ) -> io::Error {
        if self.check(3).is_ok()
            && matches!(self.lookup(dir, name), Ok(None))
            && self
                .write_and_verify(dir, name, backup.as_file_mut(), size, digest)
                .is_ok_and(|actual| actual.is_some())
        {
            return io::Error::other(format!("{error} Restored the original book."));
        }
        backup.disable_cleanup(true);
        io::Error::other(format!(
            "{error} Original saved at {}",
            backup.path().display()
        ))
    }

    pub(super) fn delete(&self, directory: &str, entry: &Entry) -> io::Result<()> {
        let directory = folder_path(directory)?;
        // Post-order traversal also supports folders that exceed the call stack.
        let mut pending = vec![(directory, entry.clone(), false)];
        while let Some((dir, e, visited)) = pending.pop() {
            let path = join(&dir, &e.name);
            if !visited {
                if self
                    .files(&dir)?
                    .into_iter()
                    .find(|v| v.name == e.name)
                    .as_ref()
                    != Some(&e)
                {
                    return Err(io::Error::other(format!(
                        "{} has changed. Refresh before deleting.",
                        e.name
                    )));
                }
                if e.folder {
                    pending.push((dir, e, true));
                    let children = self.files(&path)?;
                    pending.extend(
                        children
                            .into_iter()
                            .rev()
                            .map(|child| (path.clone(), child, false)),
                    );
                    continue;
                }
            }
            self.response("DELETE", &format!("/edit?path={}", quote(&path, false)), 12)?;
            if self.files(&dir)?.into_iter().any(|v| v.name == e.name) {
                return Err(io::Error::other(format!(
                    "The reader still lists {path}. Deletion stopped."
                )));
            }
        }
        Ok(())
    }
}
