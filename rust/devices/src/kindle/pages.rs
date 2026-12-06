//! APNX positions address uncompressed MOBI bytes, including markup.
use crate::TransferBook;
use serde_json::Value;
use std::io;

fn accurate(text: &[u8]) -> Option<Vec<u32>> {
    let (mut tag, mut check, mut closing, mut paragraph) = (false, false, false, false);
    let (mut lines, mut chars) = (0usize, 0usize);
    let mut pages = Vec::new();
    for (offset, &byte) in text.iter().enumerate() {
        let position = if check {
            if byte == b'/' {
                closing = true;
                continue;
            }
            let new = byte == b'p' && !closing;
            if byte == b'p' {
                paragraph = !closing;
            }
            check = false;
            closing = false;
            if new {
                Some(offset.saturating_sub(2))
            } else {
                None
            }
        } else if byte == b'<' {
            tag = true;
            check = true;
            None
        } else if byte == b'>' {
            tag = false;
            check = false;
            None
        } else if paragraph && !tag {
            chars += 1;
            if chars == 70 {
                chars = 0;
                Some(offset)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(pos) = position {
            if lines.is_multiple_of(32) {
                pages.push(u32::try_from(pos).ok()?);
            }
            lines += 1;
        }
    }
    Some(pages)
}

fn pagebreak(text: &[u8]) -> Vec<u32> {
    let mut pages = Vec::new();
    let mut offset = 0;
    while let Some(i) = text[offset..].iter().position(|&b| b == b'<') {
        let start = offset + i;
        let Some(end) = text[start..].iter().position(|&b| b == b'>') else {
            break;
        };
        offset = start + end + 1;
        if text[start..offset].windows(9).any(|w| w == b"pagebreak") {
            pages.push(offset as u32);
        }
    }
    pages
}

fn field<'a>(book: &'a TransferBook, key: &Value) -> Option<&'a Value> {
    let k = key.as_str()?;
    if k.is_empty() {
        return None;
    }
    book.metadata
        .get(k)
        .or_else(|| book.metadata["user_metadata"].get(k)?.get("#value#"))
}
pub(super) fn offsets(
    book: &TransferBook,
    opts: &Value,
    length: u32,
    mtp: bool,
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
    let default = opts[1].as_str().unwrap_or("fast");
    let override_name = opts[3].as_str().unwrap_or("");
    let proposed = field(book, &opts[3])
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let method = match proposed.as_deref() {
        Some(v @ ("accurate" | "pagebreak" | "fast")) => v,
        _ if mtp && !override_name.is_empty() => "fast",
        _ => default,
    };
    if matches!(method, "accurate" | "pagebreak")
        && let Ok(text) = bindery_formats::mobi_page_text(&book.file)
    {
        let pages = if method == "accurate" {
            accurate(&text).unwrap_or_default()
        } else {
            pagebreak(&text)
        };
        if !pages.is_empty() {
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
        let spec=db.query_row("SELECT id,normalized FROM custom_columns WHERE label=? AND mark_for_delete=0 AND is_multiple=0 AND datatype IN ('text','int','float','enumeration','rating')",[&key[1..]],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?))).optional().map_err(io::Error::other)?;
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
