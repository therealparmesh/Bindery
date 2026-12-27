//! Lightweight structured diagnostic log for device discovery and transfers.
//!
//! Always keeps the most recent 512 single-line metadata events in memory so
//! desktop users can copy a transfer log from **Devices -> Advanced device
//! settings**, and optionally mirrors every line to stderr (`BINDERY_DEVICE_LOG=1`
//! or `stderr`) or a file (`BINDERY_DEVICE_LOG=/path/to/device.log`).

use chrono::{SecondsFormat, Utc};
use std::{
    collections::VecDeque,
    env,
    fmt::{self, Write as _},
    fs::{self, OpenOptions},
    io::{self, Write as _},
    path::Path,
    sync::{LazyLock, Mutex},
};

const MAX_ENTRIES: usize = 512;
const MAX_DETAIL_CHARS: usize = 512;

enum Sink {
    Off,
    Stderr,
    File(Mutex<fs::File>),
}

static BUFFER: LazyLock<Mutex<VecDeque<String>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(64)));

static SINK: LazyLock<Sink> = LazyLock::new(|| {
    let Some(raw) = env::var_os("BINDERY_DEVICE_LOG") else {
        return Sink::Off;
    };
    let text = raw.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("0")
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("off")
    {
        return Sink::Off;
    }
    if trimmed.eq_ignore_ascii_case("1")
        || trimmed.eq_ignore_ascii_case("true")
        || trimmed.eq_ignore_ascii_case("stderr")
    {
        return Sink::Stderr;
    }
    match open_log_file(Path::new(trimmed)) {
        Ok(file) => Sink::File(Mutex::new(file)),
        Err(err) => {
            let _ = writeln!(
                io::stderr().lock(),
                "{} [diag] sink_open_err path={} err={}",
                timestamp(),
                quote(trimmed),
                quote(&err.to_string()),
            );
            Sink::Stderr
        }
    }
});

fn open_log_file(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Zero-allocation single-line quoted value for diagnostic key-value fields.
pub(crate) struct Quoted<'a>(&'a str);

pub(crate) fn quote(value: &str) -> Quoted<'_> {
    Quoted(value)
}

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for ch in self.0.chars() {
            match ch {
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                '\r' | '\n' | '\t' => f.write_char(' ')?,
                c if c.is_control() => f.write_char(' ')?,
                c => f.write_char(c)?,
            }
        }
        f.write_char('"')
    }
}

fn sanitize_detail(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_DETAIL_CHARS));
    let mut count = 0usize;
    let mut prev_space = true;
    let mut truncated = false;
    for ch in raw.chars() {
        let clean = if ch.is_control() { ' ' } else { ch };
        if clean == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= MAX_DETAIL_CHARS {
            truncated = true;
            break;
        }
        out.push(clean);
        count += 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if truncated {
        out.push('…');
    }
    out
}

fn format_entry(ts: &str, scope: &str, event: &str, detail: fmt::Arguments<'_>) -> String {
    let mut raw_detail = String::new();
    let _ = raw_detail.write_fmt(detail);
    let clean = sanitize_detail(&raw_detail);
    if clean.is_empty() {
        format!("{ts} [{scope}] {event}")
    } else {
        format!("{ts} [{scope}] {event} {clean}")
    }
}

fn push_ring(buf: &mut VecDeque<String>, line: String) {
    if buf.len() >= MAX_ENTRIES {
        buf.pop_front();
    }
    buf.push_back(line);
}

/// Record a metadata-only diagnostic event (never pass passwords, hashes, or file contents).
pub fn record(scope: &str, event: &str, detail: fmt::Arguments<'_>) {
    let line = format_entry(&timestamp(), scope, event, detail);
    match &*SINK {
        Sink::Off => {}
        Sink::Stderr => {
            let _ = writeln!(io::stderr().lock(), "{line}");
        }
        Sink::File(file) => {
            let mut guard = file.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(guard, "{line}");
        }
    }
    let mut buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    push_ring(&mut buf, line);
}

/// Number of buffered diagnostic lines currently in memory.
pub fn len() -> usize {
    BUFFER.lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Return the buffered diagnostic log joined with newlines.
pub fn dump() -> String {
    let buf = BUFFER.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = String::new();
    for (i, line) in buf.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Clear the in-memory diagnostic ring buffer.
pub fn clear() {
    BUFFER.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_quote_collapse_control_chars_and_bound_length() {
        let quoted = format!("{}", quote("Dune\n\"Part\\1\"\t\x07"));
        assert_eq!(quoted, "\"Dune \\\"Part\\\\1\\\"  \"");

        let long = "a".repeat(MAX_DETAIL_CHARS + 40);
        let line = format_entry(
            "2026-12-23T00:00:00.000Z",
            "folder",
            "send_ok",
            format_args!("  {long}  "),
        );
        assert!(line.ends_with('…'));
        assert!(line.starts_with("2026-12-23T00:00:00.000Z [folder] send_ok a"));
    }

    #[test]
    fn ring_buffer_caps_at_max_entries_and_file_sink_appends() {
        let mut ring = VecDeque::new();
        for i in 0..(MAX_ENTRIES + 25) {
            push_ring(&mut ring, format!("line-{i}"));
        }
        assert_eq!(ring.len(), MAX_ENTRIES);
        assert_eq!(ring.front().map(String::as_str), Some("line-25"));
        assert_eq!(
            ring.back().map(String::as_str),
            Some(format!("line-{}", MAX_ENTRIES + 24).as_str())
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("device.log");
        {
            let mut file = open_log_file(&path).unwrap();
            writeln!(file, "first").unwrap();
        }
        {
            let mut file = open_log_file(&path).unwrap();
            writeln!(file, "second").unwrap();
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "first\nsecond\n");
    }
}
