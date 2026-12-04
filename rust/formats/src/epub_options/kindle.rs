//! The Kindle encoder looks up embedded resource names literally. Prepare a private EPUB
//! with URI-safe member names so a percent-encoded space or Unicode name still resolves.
use super::{Paths, css_urls, decode_xml, free_name, rewrite_xml};
use crate::metadata::{entry, package_path, resolve, xml};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) fn prepare(input: &Path) -> Result<Option<NamedTempFile>, String> {
    let mut archive = ZipArchive::new(File::open(input).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut names = Vec::new();
    let mut used = BTreeSet::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index).map_err(|e| e.to_string())?;
        if file.is_dir() {
            continue;
        }
        let name = file.name().map_err(|e| e.to_string())?.into_owned();
        used.insert(name.to_lowercase());
        names.push(name);
    }
    let mut paths = Paths::new();
    for (index, name) in names.iter().enumerate() {
        if name.starts_with("META-INF/")
            || name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
        {
            continue;
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let target = free_name(&mut used, &format!("kindle_resource_{index}"), &ext);
        paths.insert(name.clone(), target);
    }
    if paths.is_empty() {
        return Ok(None);
    }
    let opf = package_path(&mut archive)?;
    let content = xml(&mut archive, &opf)?;
    let document = super::parse(&content)?;
    let kinds: BTreeMap<_, _> = document
        .descendants()
        .filter(|n| {
            n.tag_name().name() == "item"
                && n.parent_element()
                    .is_some_and(|p| p.tag_name().name() == "manifest")
        })
        .filter_map(|n| {
            Some((
                resolve(&opf, n.attribute("href")?)?,
                n.attribute("media-type")?,
            ))
        })
        .collect();
    paths.retain(|name, _| name == &opf || kinds.contains_key(name));
    if paths.is_empty() {
        return Ok(None);
    }
    for name in &names {
        paths.entry(name.clone()).or_insert_with(|| name.clone());
    }
    let mut output = tempfile::Builder::new()
        .suffix(".epub")
        .tempfile()
        .map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(output.as_file_mut());
    for name in names {
        let target = &paths[&name];
        let kind = kinds.get(&name).copied().unwrap_or_default();
        let chapter = matches!(kind, "application/xhtml+xml" | "text/html");
        if chapter
            || name == opf
            || matches!(
                kind,
                "text/css" | "image/svg+xml" | "application/x-dtbncx+xml" | "application/smil+xml"
            )
            || matches!(
                name.as_str(),
                "META-INF/container.xml" | "META-INF/encryption.xml"
            )
        {
            let data = entry(&mut archive, &name, 32 * 1024 * 1024)?;
            let (text, encoding) = decode_xml(&data, &name)?;
            let next = if kind == "text/css" {
                css_urls(&text, &name, &paths)
            } else {
                let text = if chapter && super::parse(&text).is_err() {
                    crate::html_input::xhtml(&text)?
                } else {
                    text
                };
                rewrite_xml(text, name.as_str(), &paths)?
            };
            let options =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file(target.as_str(), options)
                .map_err(|e| e.to_string())?;
            zip.write_all(&encoding.encode(&next))
                .map_err(|e| e.to_string())?;
        } else {
            let file = archive.by_name(&name).map_err(|e| e.to_string())?;
            zip.raw_copy_file_rename(file, target.as_str())
                .map_err(|e| e.to_string())?;
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(Some(output))
}
