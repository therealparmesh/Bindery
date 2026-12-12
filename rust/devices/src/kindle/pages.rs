//! APNX page-map offsets for sideloaded Kindle books.
use crate::TransferBook;
use serde_json::Value;
use std::io;

fn field<'a>(book: &'a TransferBook, key: &Value) -> Option<&'a Value> {
    let k = key.as_str()?;
    if k.is_empty() {
        return None;
    }
    book.metadata
        .get(k)
        .or_else(|| book.metadata["user_metadata"].get(k)?.get("#value#"))
}

// APNX stores byte positions in the original MOBI markup. Parsing and
// re-serializing the book would shift those offsets. Malformed records and
// unsupported compression fall back to the ordinary fast page map.
fn markup(path: &std::path::Path, length: u32) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0; 78];
    file.read_exact(&mut header).ok()?;
    let count = usize::from(u16::from_be_bytes([header[76], header[77]]));
    if count < 2 || length > 64 * 1024 * 1024 {
        return None;
    }
    let mut directory = vec![0; count * 8];
    file.read_exact(&mut directory).ok()?;
    let offset = |i| super::word(&directory, i * 8).map(u64::from);
    file.seek(SeekFrom::Start(offset(0)?)).ok()?;
    let mut first = [0; 16];
    file.read_exact(&mut first).ok()?;
    let compression = u16::from_be_bytes([first[0], first[1]]);
    let records = usize::from(u16::from_be_bytes([first[8], first[9]]));
    if first[12..14] != [0, 0] || records >= count || !matches!(compression, 1 | 2) {
        return None;
    }
    let mut flags = [0; 2];
    if offset(1)?.checked_sub(offset(0)?)? >= 244 {
        file.seek(SeekFrom::Start(offset(0)? + 242)).ok()?;
        file.read_exact(&mut flags).ok()?;
    }
    let flags = u16::from_be_bytes(flags);
    let mut html = Vec::new();
    let end = file.metadata().ok()?.len();
    for i in 1..=records {
        let start = offset(i)?;
        let size = offset(i + 1).unwrap_or(end).checked_sub(start)?;
        if size > 1024 * 1024 {
            return None;
        }
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut data = vec![0; size as usize];
        file.read_exact(&mut data).ok()?;
        // Each flagged trailer encodes its own length backwards in 7-bit groups.
        for _ in 0..(flags >> 1).count_ones() {
            let mut size = 0;
            for (j, b) in data.iter().rev().take(4).enumerate() {
                size |= usize::from(b & 0x7f) << (7 * j);
                if b & 0x80 != 0 {
                    break;
                }
            }
            data.truncate(data.len().checked_sub(size)?);
        }
        if flags & 1 != 0 {
            data.truncate(data.len().checked_sub(usize::from(data.last()? & 3) + 1)?);
        }
        if compression == 2 {
            data = bindery_formats::ebook_rs::decompress_palmdoc(&data);
        }
        html.extend_from_slice(&data);
        if html.len() >= length as usize {
            break;
        }
    }
    if html.len() < length as usize {
        return None;
    }
    html.truncate(length as usize);
    html.make_ascii_lowercase();
    Some(html)
}

fn accurate(html: &[u8]) -> Vec<u32> {
    // Match calibre's byte-based paragraph heuristic, including its start
    // offset one byte before the opening tag and carry across paragraphs.
    let (mut in_tag, mut paragraph) = (false, false);
    let (mut chars, mut lines) = (0, 0usize);
    let mut pages = Vec::new();
    for (i, &byte) in html.iter().enumerate() {
        let line = match byte {
            b'<' => {
                in_tag = true;
                if html[i..].starts_with(b"</p") {
                    paragraph = false;
                }
                if !html[i..].starts_with(b"<p") {
                    continue;
                }
                paragraph = true;
                i.saturating_sub(1)
            }
            b'>' => {
                in_tag = false;
                continue;
            }
            _ if paragraph && !in_tag => {
                chars += 1;
                if chars < 70 {
                    continue;
                }
                chars = 0;
                i
            }
            _ => continue,
        };
        if lines.is_multiple_of(32) {
            pages.push(line as u32);
        }
        lines += 1;
    }
    pages
}

fn from_markup(html: &[u8], method: &str) -> Vec<u32> {
    if method == "accurate" {
        return accurate(html);
    }
    static BREAKS: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?-u)<[^>]*pagebreak[^>]*>").unwrap()
    });
    BREAKS
        .find_iter(html)
        .take(usize::from(u16::MAX) + 1)
        .map(|m| m.end() as u32)
        .collect()
}

pub(super) fn offsets(
    book: &TransferBook,
    opts: &Value,
    length: u32,
    payload: &std::path::Path,
) -> io::Result<Vec<u32>> {
    let count = field(book, &opts[2])
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().map(|n| n as i64))
                .or_else(|| v.as_str()?.trim().parse().ok())
        })
        .unwrap_or(0);
    if count != 0 {
        let count = u32::try_from(count)
            .ok()
            .filter(|&n| n > 0 && n <= length && n <= u16::MAX.into())
            .ok_or_else(|| {
                io::Error::other("Kindle page count exceeds the text or APNX capacity")
            })?;
        let step = length / count;
        return Ok((0..count).map(|n| n * step).collect());
    }
    let method = field(book, &opts[3])
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|s| matches!(s.as_str(), "fast" | "accurate" | "pagebreak"));
    let default = if opts[1] == true {
        "accurate"
    } else {
        opts[1].as_str().unwrap_or("fast")
    };
    let method = method.as_deref().unwrap_or(default);
    if matches!(method, "accurate" | "pagebreak")
        && let Some(html) = markup(payload, length)
    {
        let pages = from_markup(&html, method);
        if !pages.is_empty() && pages.len() <= usize::from(u16::MAX) {
            return Ok(pages);
        }
    }
    Ok((0..length).step_by(2300).collect())
}

/// Resolve only the configured scalar custom columns in the library read transaction.
pub(crate) fn read_page_columns(
    db: &rusqlite::Connection,
    id: i64,
    opts: &Value,
    metadata: &mut Value,
) -> io::Result<()> {
    use rusqlite::{OptionalExtension, types::Value as Sql};
    for key in [2, 3]
        .into_iter()
        .filter_map(|i| opts[i].as_str())
        .filter(|k| k.starts_with('#'))
    {
        let spec = db
            .query_row(
                "SELECT id,normalized FROM custom_columns WHERE label=? AND mark_for_delete=0 AND is_multiple=0 AND datatype IN ('text','int','float','enumeration','rating')",
                [&key[1..]],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
            )
            .optional()
            .map_err(io::Error::other)?;
        let Some((n, normalized)) = spec else {
            continue;
        };
        let table = format!("custom_column_{n}");
        let query = if normalized {
            format!(
                "SELECT t.value FROM {table} t JOIN books_{table}_link l ON t.id=l.value WHERE l.book=?"
            )
        } else {
            format!("SELECT value FROM {table} WHERE book=?")
        };
        let raw = db
            .query_row(&query, [id], |r| r.get::<_, Sql>(0))
            .optional()
            .map_err(io::Error::other)?;
        let value = match raw {
            Some(Sql::Integer(v)) => Value::from(v),
            Some(Sql::Real(v)) => Value::from(v),
            Some(Sql::Text(v)) => Value::from(v),
            _ => continue,
        };
        metadata[key] = value;
    }
    Ok(())
}
