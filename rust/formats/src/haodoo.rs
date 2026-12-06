//! Haodoo Palm databases use Big5 or UTF-16LE text records. The header carries
//! the book title, chapter count and chapter names in reading order.
use ebook_rs::{Book, dom::xml_escape};
use std::fmt::Write;

fn punctuation(s: &str) -> String {
    const OLD: &str = "︵︶︷︸︹︺︻︼︗︘﹇﹈︽︾︿﹀﹁﹂﹃﹄｜︙ⸯ│￤";
    const NEW: &str = "（）｛｝〔〕【】〖〗［］《》〈〉「」『』—…～……";
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '　' {
            out.push_str("  ");
        } else if let Some(i) = OLD.chars().position(|v| v == c) {
            out.push(NEW.chars().nth(i).unwrap());
        } else {
            out.push(c);
        }
    }
    out
}

pub(crate) fn read(bytes: &[u8]) -> Result<Book, String> {
    let unicode = match bytes.get(60..68) {
        Some(b"BOOKMTIT") => false,
        Some(b"BOOKMTIU") => true,
        _ => return Err("Unknown Haodoo database identifier".into()),
    };
    let records = u16::from_be_bytes(
        bytes
            .get(76..78)
            .ok_or("Truncated Haodoo header")?
            .try_into()
            .unwrap(),
    ) as usize;
    let directory = bytes
        .get(78..78 + records * 8)
        .ok_or("Truncated Haodoo record directory")?;
    let mut offsets = directory
        .as_chunks::<8>()
        .0
        .iter()
        .map(|v| u32::from_be_bytes(v[..4].try_into().unwrap()) as usize)
        .collect::<Vec<_>>();
    offsets.push(bytes.len());
    if records == 0 || offsets[0] < 78 + records * 8 || offsets.windows(2).any(|p| p[0] > p[1]) {
        return Err("Invalid Haodoo record offsets".into());
    }
    let section = |i: usize| &bytes[offsets[i]..offsets[i + 1]];
    let decode = |b: &[u8]| {
        let text = if unicode {
            let vals = b
                .chunks(2)
                .map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)]))
                .collect::<Vec<_>>();
            String::from_utf16_lossy(&vals)
        } else {
            encoding_rs::BIG5
                .decode_without_bom_handling(b)
                .0
                .into_owned()
        };
        punctuation(text.trim_end_matches('\0'))
    };
    let mut fields = Vec::new();
    let delim: &[u8] = if unicode { b"\x1b\0" } else { b"\x1b" };
    let mut raw = section(0);
    while let Some(i) = raw.windows(delim.len()).position(|v| v == delim) {
        if i > 0 {
            fields.push(&raw[..i]);
        }
        raw = &raw[i + delim.len()..];
    }
    fields.push(raw);
    if fields.len() < 3 {
        return Err("Invalid Haodoo chapter header".into());
    }
    let title = decode(fields[0]).trim().to_owned();
    let count = String::from_utf8_lossy(fields[1])
        .replace('\0', "")
        .trim()
        .parse::<usize>()
        .map_err(|e| e.to_string())?;
    let chapters: Vec<_> = if unicode {
        decode(fields[2]).lines().map(str::to_owned).collect()
    } else {
        fields[2..].iter().map(|v| decode(v)).collect()
    };
    if count == 0 || count >= records || count > chapters.len() {
        return Err("Incomplete Haodoo chapter directory".into());
    }
    let mut html = format!(
        "<html lang=\"zh-TW\"><head><title>{}</title></head><body>",
        xml_escape(&title)
    );
    for (i, heading) in chapters.iter().take(count).enumerate() {
        let chapter = decode(section(i + 1));
        let matches = chapter.lines().position(|line| line.contains(heading));
        if matches.is_none() {
            let _ = write!(html, "<h1>{}</h1>", xml_escape(heading));
        }
        for (n, line) in chapter.lines().enumerate() {
            let tag = if Some(n) == matches { "h1" } else { "p" };
            let _ = write!(html, "<{tag}>{}</{tag}>", xml_escape(line.trim()));
        }
    }
    html.push_str("</body></html>");
    let mut book =
        ebook_rs::formats::parse_html(html.as_bytes(), &title).map_err(|e| e.to_string())?;
    let author = if bytes[35] == 2 {
        decode(&bytes[..35])
    } else {
        "Unknown".into()
    };
    book.opf_mut().metadata.creators = vec![author];
    book.opf_mut().metadata.languages = vec!["zh-TW".into()];
    Ok(book)
}
