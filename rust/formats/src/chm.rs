//! CHM tables of contents use HTML sitemap objects. The binary #SYSTEM stream
//! supplies the default topic, project title and language.
use ebook_rs::{Book, DomNode, EbookDomTree, EpubArchive, NavPoint};
use libchm::{ChmFile, EntrySel};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

fn settings(raw: &[u8]) -> BTreeMap<u16, &[u8]> {
    let mut fields = BTreeMap::new();
    let mut body = raw.get(4..).unwrap_or_default();
    while let Some(head) = body.get(..4) {
        let tag = u16::from_le_bytes([head[0], head[1]]);
        let size = u16::from_le_bytes([head[2], head[3]]) as usize;
        let Some(value) = body.get(4..4 + size) else {
            break;
        };
        fields.entry(tag).or_insert(value);
        body = &body[4 + size..];
    }
    fields
}
fn decode(b: &[u8], encoding: &'static encoding_rs::Encoding) -> String {
    if let Ok(s) = std::str::from_utf8(b) {
        s.trim_end_matches('\0').into()
    } else {
        encoding.decode(b).0.trim_end_matches('\0').into()
    }
}
fn hhc(bytes: &str, root: &str) -> Vec<(String, String)> {
    let doc = EbookDomTree::parse(bytes);
    let mut nodes = doc.root_nodes.iter().rev().collect::<Vec<_>>();
    let mut entries = Vec::new();
    while let Some(n) = nodes.pop() {
        let DomNode::Element {
            tag_name, children, ..
        } = n
        else {
            continue;
        };
        nodes.extend(children.iter().rev());
        if !tag_name.eq_ignore_ascii_case("object") {
            continue;
        }
        let (mut path, mut label) = (None, None);
        for c in children {
            let DomNode::Element {
                tag_name,
                attributes,
                ..
            } = c
            else {
                continue;
            };
            if !tag_name.eq_ignore_ascii_case("param") {
                continue;
            }
            let attr = |key: &str| {
                attributes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v)
            };
            let Some(name) = attr("name") else {
                continue;
            };
            let Some(value) = attr("value") else {
                continue;
            };
            if name.eq_ignore_ascii_case("local") {
                path = Some(value.as_str());
            }
            if name.eq_ignore_ascii_case("name") {
                label = Some(value.as_str());
            }
        }
        let Some(path) = path else { continue };
        let path = path.replace('\\', "/");
        let name = if path.starts_with('/') {
            crate::metadata::resolve("", path.trim_start_matches('/'))
        } else {
            crate::metadata::resolve(root, &path)
        };
        if let Some(path) = name {
            entries.push((
                path,
                label
                    .map(ebook_rs::decode_html_entities)
                    .unwrap_or_default(),
            ));
        }
    }
    entries
}

pub(crate) fn open(path: &Path, title: &str) -> Result<Book, String> {
    let mut file = ChmFile::open(path).map_err(|e| e.to_string())?;
    let system = file.read_path("/#SYSTEM").unwrap_or_default();
    let sys = settings(&system);
    let lcid = sys
        .get(&4)
        .and_then(|v| v.get(..4))
        .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
        .unwrap_or(0);
    let encoding = match lcid & 0xffff {
        0x0804 | 0x1004 => encoding_rs::GBK,
        0x0404 | 0x0c04 | 0x1404 => encoding_rs::BIG5,
        0x0411 => encoding_rs::SHIFT_JIS,
        0x0412 => encoding_rs::EUC_KR,
        0x0419 => encoding_rs::WINDOWS_1251,
        _ => encoding_rs::WINDOWS_1252,
    };
    let title = sys
        .get(&3)
        .map(|s| decode(s, encoding))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.into());
    let mut archive = EpubArchive::empty();
    let mut budget = crate::archives::BUDGET;
    let mut files = BTreeMap::new();
    let entries = file
        .entries(EntrySel::NORMAL | EntrySel::FILES)
        .map_err(|e| e.to_string())?;
    if entries.len() > 100_000 {
        return Err("Too many CHM entries".into());
    }
    for entry in entries {
        let name = entry.path.trim_start_matches('/').replace('\\', "/");
        if name
            .split('/')
            .any(|p| p == ".." || p.contains([':', '\0']))
        {
            continue;
        }
        budget = budget
            .checked_sub(entry.length)
            .ok_or("CHM contents are too large")?;
        let mut bytes = file.read(&entry).map_err(|e| e.to_string())?;
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".html") || lower.ends_with(".htm") || lower.ends_with(".hhc") {
            bytes = decode(&bytes, encoding).into_bytes();
        }
        files.insert(lower, name.clone());
        archive.insert(name, bytes);
    }
    let toc_name = sys
        .get(&0)
        .and_then(|v| {
            files.get(
                &decode(v, encoding)
                    .trim_start_matches('/')
                    .replace('\\', "/")
                    .to_ascii_lowercase(),
            )
        })
        .or_else(|| {
            files
                .iter()
                .find(|(p, _)| p.ends_with(".hhc"))
                .map(|(_, name)| name)
        });
    let mut order = toc_name
        .and_then(|name| archive.read_string(name).ok().map(|s| hhc(&s, name)))
        .unwrap_or_default();
    if order.is_empty()
        && let Some(v) = sys.get(&2)
    {
        let p = decode(v, encoding)
            .trim_start_matches('/')
            .replace('\\', "/");
        order.push((p, title.clone()));
    }
    let mut visited = BTreeSet::new();
    let mut ranks = BTreeMap::new();
    let mut toc = Vec::new();
    for (path, label) in order {
        let Some(name) = files.get(&path.to_ascii_lowercase()) else {
            continue;
        };
        if !visited.insert(name) {
            continue;
        }
        ranks.insert(name.clone(), ranks.len());
        toc.push(NavPoint {
            id: format!("chm-topic-{}", toc.len() + 1),
            label: if label.is_empty() {
                name.clone()
            } else {
                label
            },
            href: name.clone(),
            full_path: name.clone(),
            subitems: vec![],
        });
    }
    let mut book =
        ebook_rs::formats::parse_zip_ebook(&archive, &title).map_err(|e| e.to_string())?;
    book.opf_mut().metadata.title = title;
    if !toc.is_empty() {
        book.sections_mut()
            .sort_by_key(|s| ranks.get(&s.full_path).copied().unwrap_or(usize::MAX));
        for (i, s) in book.sections_mut().iter_mut().enumerate() {
            s.index = i;
        }
        book.opf_mut()
            .spine
            .sort_by_key(|s| ranks.get(&s.href).copied().unwrap_or(usize::MAX));
        for (i, s) in book.opf_mut().spine.iter_mut().enumerate() {
            s.index = i;
        }
        *book.toc_mut() = toc;
    }
    Ok(book)
}
