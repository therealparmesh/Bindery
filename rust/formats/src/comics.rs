//! Comic Book Collection indexes name their books and their reading order.
//! ZIP members stay in memory and no archive path is written to the filesystem.
use crate::archives::{BUDGET, Files};
use ebook_rs::{Book, EpubArchive, NavPoint, dom::xml_escape};
use std::{
    cmp::Ordering,
    fs::File,
    io::{Cursor, Read, Seek},
    path::Path,
};
use zip::ZipArchive;

fn read<R: Read + Seek>(
    z: &mut ZipArchive<R>,
    name: &str,
    budget: &mut u64,
) -> Result<Vec<u8>, String> {
    let member = z.by_name(name).map_err(|e| format!("{name}: {e}"))?;
    if member.size() > *budget {
        return Err(format!("Comic exceeds the available size limit: {name}"));
    }
    let mut bytes = Vec::new();
    member
        .take(*budget + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    *budget = budget
        .checked_sub(bytes.len() as u64)
        .ok_or("Comic exceeds the available size limit")?;
    Ok(bytes)
}
fn number_key(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let n = a.iter().take_while(|v| v.is_ascii_digit()).count();
            let m = b.iter().take_while(|v| v.is_ascii_digit()).count();
            let left = &a[..n];
            let right = &b[..m];
            let left = &left[left.iter().take_while(|v| **v == b'0').count()..];
            let right = &right[right.iter().take_while(|v| **v == b'0').count()..];
            let order = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[n..];
            b = &b[m..];
        } else {
            let order = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
            if order != Ordering::Equal {
                return order;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}

pub(crate) fn open(path: &Path, title: &str) -> Result<Book, String> {
    let mut collection =
        ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let index = read(&mut collection, "comics.txt", &mut (4 * 1024 * 1024))?;
    let (index, _, malformed) = encoding_rs::UTF_8.decode(&index);
    if malformed {
        return Err("Invalid comic collection index encoding".into());
    }
    let mut volumes = Vec::new();
    let mut budget = BUDGET;
    for line in index.lines().map(str::trim).filter(|v| !v.is_empty()) {
        let (name, label) = line.split_once(':').unwrap_or((line, ""));
        let name = name.trim();
        let label = if label.trim().is_empty() {
            Path::new(name)
                .file_stem()
                .and_then(|v| v.to_str())
                .unwrap_or(name)
        } else {
            label.trim()
        };
        if collection.index_for_name(name).is_none() {
            continue;
        }
        let data = read(&mut collection, name, &mut (256 * 1024 * 1024))?;
        let files = volume(name, data, &mut budget)?;
        volumes.push((label.to_owned(), files));
    }
    from_volumes(title, volumes)
}
fn volume(name: &str, data: Vec<u8>, budget: &mut u64) -> Result<Files, String> {
    let ext = Path::new(name)
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "cb7" => crate::archives::seven(data, budget),
        "cbr" => crate::archives::rar(data, budget),
        "cbz" => {
            let mut z = ZipArchive::new(Cursor::new(data)).map_err(|e| e.to_string())?;
            let mut files = Files::new();
            for i in 0..z.len() {
                let name = z
                    .by_index(i)
                    .map_err(|e| e.to_string())?
                    .name()
                    .map_err(|e| e.to_string())?
                    .into_owned();
                if EpubArchive::get_mime_type(&name).starts_with("image/") {
                    let bytes = read(&mut z, &name, budget)?;
                    files.insert(name, bytes);
                }
            }
            Ok(files)
        }
        _ => Err(format!("Unsupported comic member: {name}")),
    }
}
pub(crate) fn single(path: &Path, title: &str) -> Result<Book, String> {
    let mut budget = BUDGET;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("Invalid comic filename")?;
    let files = volume(
        name,
        std::fs::read(path).map_err(|e| e.to_string())?,
        &mut budget,
    )?;
    from_volumes(title, vec![(title.to_owned(), files)])
}
pub(crate) fn from_volumes(title: &str, volumes: Vec<(String, Files)>) -> Result<Book, String> {
    let mut archive = EpubArchive::empty();
    let (mut manifest, mut spine) = (String::new(), String::new());
    let mut toc = Vec::new();
    let mut page = 0;
    for (label, mut files) in volumes {
        let mut names = files
            .keys()
            .filter(|path| {
                !path
                    .split('/')
                    .any(|p| p.starts_with('.') || p == "__MACOSX")
                    && EpubArchive::get_mime_type(path).starts_with("image/")
            })
            .cloned()
            .collect::<Vec<_>>();
        let mixed = names
            .windows(2)
            .any(|pair| pair[0].matches('/').count() != pair[1].matches('/').count());
        names.sort_by(|a, b| {
            if mixed {
                number_key(
                    a.rsplit('/').next().unwrap_or(a),
                    b.rsplit('/').next().unwrap_or(b),
                )
            } else {
                number_key(a, b)
            }
        });
        if names.is_empty() {
            return Err(format!("Comic contains no pages: {label}"));
        }
        let first = page;
        for resource in names {
            let data = files.remove(&resource).ok_or("Missing comic image")?;
            let media = EpubArchive::get_mime_type(&resource);
            let extension = Path::new(&resource)
                .extension()
                .and_then(|s| s.to_str())
                .ok_or("Missing comic image extension")?
                .to_ascii_lowercase();
            let img = format!("image{page}.{extension}");
            archive.insert(&img, data);
            let html = format!(
                "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head><body><img src=\"{img}\" alt=\"Page {}\"/></body></html>",
                xml_escape(&label),
                page - first + 1
            );
            let href = format!("page{page}.xhtml");
            archive.insert(&href, html.into_bytes());
            manifest.push_str(&format!(r#"<item id="page{page}" href="{href}" media-type="application/xhtml+xml"/><item id="image{page}" href="{img}" media-type="{media}"/>"#));
            spine.push_str(&format!(r#"<itemref idref="page{page}"/>"#));
            page += 1;
        }
        let href = format!("page{first}.xhtml");
        toc.push(NavPoint {
            id: format!("comic{first}"),
            label,
            href: href.clone(),
            full_path: href,
            subitems: vec![],
        });
    }
    if page == 0 {
        return Err("Comic collection has no readable comics".into());
    }
    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title><meta name="cover" content="image0"/></metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#,
        xml_escape(title)
    );
    archive.insert("book.opf", opf.into_bytes());
    archive.insert(
        "META-INF/container.xml",
        br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#
            .to_vec(),
    );
    let mut book = Book::from_archive_with_passphrase(archive, None).map_err(|e| e.to_string())?;
    *book.toc_mut() = toc;
    Ok(book)
}
