//! Older Kindles store Topaz notes in TAN and highlight bodies in My Clippings.
use super::{AnnotationKind, DeviceAnnotation, Entries, word};
use std::{fs::File, io::Read, path::Path};

pub(super) fn location(pos: u32) -> u32 {
    (f64::from(pos) / 33.33 + 1.) as u32
}

fn clipping_location(raw: &str) -> Option<u32> {
    let lower = raw.to_ascii_lowercase();
    let slice = lower
        .find("location")
        .map(|i| &raw[i + "location".len()..])
        .or_else(|| lower.find("loc.").map(|i| &raw[i + "loc.".len()..]))
        .unwrap_or(raw);
    slice
        .split(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse::<u32>().ok())
}

pub(super) fn marks(
    data: &[u8],
    title: &str,
    clippings: &[DeviceAnnotation],
) -> Option<(Entries, u32)> {
    let last = word(data, 5)?;
    let mut rest = data.get(13..)?;
    let mut entries = Entries::new();
    for _ in 0..word(data, 9)? {
        let kind = *rest.get(1)?;
        let pos = word(rest, 2)?;
        let len = word(rest, 10)?;
        rest = rest.get(14..)?;
        let body = if len == u32::MAX {
            &[][..]
        } else {
            let (body, tail) = rest.get(2..)?.split_at_checked(len as usize)?;
            rest = tail;
            body
        };
        if pos == last {
            continue;
        }
        let loc = location(pos);
        let entry = match kind {
            0 => (AnnotationKind::Bookmark, format!("Location {loc}")),
            1 => {
                let text = clippings
                    .iter()
                    .find(|a| {
                        a.source_user == "kindle"
                            && a.kind == AnnotationKind::Highlight
                            && a.book_title == title
                            && clipping_location(&a.location) == Some(loc)
                    })
                    .map_or_else(|| "Highlight text unavailable".into(), |a| a.text.clone());
                (AnnotationKind::Highlight, text)
            }
            2 => (
                AnnotationKind::Note,
                String::from_utf8_lossy(body).into_owned(),
            ),
            _ => continue,
        };
        entries.insert((pos, entry.0 != AnnotationKind::Bookmark), entry);
    }
    Some((entries, last))
}

fn number(data: &mut &[u8]) -> Option<usize> {
    let mut n = 0;
    for _ in 0..4 {
        let byte = *data.split_off_first()?;
        n = (n << 7) | usize::from(byte & 127);
        if byte < 128 {
            return Some(n);
        }
    }
    None
}

fn field<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = number(data)?;
    data.split_off(..len)
}

pub(super) fn length(path: &Path) -> Option<u32> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let mut data = bytes.strip_prefix(b"TPZ")?.get(1..)?;
    let mut offset = None;
    for _ in 0..number(&mut data)? {
        data.split_off_first()?;
        let tag = field(&mut data)?;
        for i in 0..number(&mut data)? {
            let pos = number(&mut data)?;
            number(&mut data)?;
            number(&mut data)?;
            if tag == b"metadata" && i == 0 {
                offset = Some(pos);
            }
        }
    }
    data = data.get(offset? + 1..)?;
    if field(&mut data)? != b"metadata" {
        return None;
    }
    data.split_off_first()?;
    for _ in 0..*data.split_off_first()? {
        let key = field(&mut data)?;
        let value = field(&mut data)?;
        if key == b"bookLength" {
            return std::str::from_utf8(value).ok()?.parse().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn topaz_locations_notes_clippings_and_progress() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("metadata.calibre"),
            br#"[{"lpath":"A.azw1","title":"A","authors":["Ada"]}]"#,
        )
        .unwrap();
        fs::write(
            root.join("A.azw1"),
            b"TPZ0\x01c\x08metadata\x01\x00\x20\x00d\x08metadata\x00\x01\x0abookLength\x03200",
        )
        .unwrap();
        let txt = root.join("My Clippings.txt");
        fs::write(
            &txt,
            "A (Ada)\n- Highlight Loc. 2 | Added on Monday\n\nA < B\n==========\n",
        )
        .unwrap();
        let clips = super::super::super::read_kindle_clippings(&txt).unwrap();
        let mut data = vec![0; 5];
        data.extend(100u32.to_be_bytes());
        data.extend(3u32.to_be_bytes());
        for (kind, pos) in [(1, 34u32), (2, 67), (0, 100)] {
            data.extend([0, kind]);
            data.extend(pos.to_be_bytes());
            data.extend([0; 4]);
            if kind == 2 {
                data.extend(4u32.to_be_bytes());
                data.extend(b"\0\0Note");
            } else {
                data.extend(u32::MAX.to_be_bytes());
            }
        }
        fs::write(root.join("A.tan"), &data).unwrap();
        let (items, reports) = super::super::super::read_sidecars(root, &clips);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "A < B");
        assert_eq!(items[1].note, "Note");
        assert!(reports[0].html.contains("Location 4 (50%)"));
        assert!(reports[0].html.contains("A &lt; B"));
        assert!(marks(&data[..data.len() - 1], "A", &clips).is_none());
    }
}
