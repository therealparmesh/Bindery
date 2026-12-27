//! USB Kindle cover restoration, read-only collections and MOBI page maps.
pub(crate) mod assets;
mod pages;
use crate::{DeviceBook, TransferBook, covers};
pub(crate) use pages::read_page_columns;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(crate) fn newer(model: &str) -> bool {
    matches!(model, "KINDLE2" | "KINDLE_DX" | "KINDLE_FIRE")
}

// A reader-supplied directory must stay inside the storage selected by the user.
pub(crate) fn subdir(root: &Path, rel: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let mut path = root.to_owned();
    for comp in rel.components() {
        let std::path::Component::Normal(name) = comp else {
            return Err(io::Error::other("Invalid reader directory"));
        };
        path.push(name);
        match path.symlink_metadata() {
            Ok(m) if m.file_type().is_dir() => (),
            Ok(_) => return Err(io::Error::other("Unexpected reader storage entry")),
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => fs::create_dir(&path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    Ok(Some(path))
}

pub(crate) fn write_at(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut out = NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing reader destination"))?,
    )?;
    out.write_all(data)?;
    out.as_file().sync_all()?;
    out.persist(path)?;
    Ok(())
}

pub(crate) fn restore(root: &Path) -> io::Result<()> {
    let Some(cache) = subdir(root, Path::new("amazon-cover-bug"), false)? else {
        return Ok(());
    };
    let Some(dest) = subdir(root, Path::new("system/thumbnails"), false)? else {
        return Ok(());
    };
    for e in fs::read_dir(cache)? {
        let e = e?;
        if !e.file_type()?.is_file() {
            continue;
        }
        let name = e.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("thumbnail_") || !name_str.ends_with("_portrait.jpg") {
            continue;
        }
        let dst = dest.join(name);
        if dst.symlink_metadata().is_ok_and(|m| {
            m.file_type().is_file() && m.len() == e.metadata().map(|m| m.len()).unwrap_or(u64::MAX)
        }) {
            continue;
        }
        let mut tmp = NamedTempFile::new_in(&dest)?;
        io::copy(&mut File::open(e.path())?, &mut tmp)?;
        tmp.as_file().sync_all()?;
        tmp.persist(dst)?;
    }
    Ok(())
}

pub(crate) fn collections(root: &Path, books: &mut [DeviceBook]) {
    let Ok(Some(system)) = subdir(root, Path::new("system"), false) else {
        return;
    };
    let file = system.join("collections.json");
    if !file
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
    {
        return;
    }
    let Some(data) = fs::read(file).ok().and_then(|bytes| {
        serde_json::from_slice::<BTreeMap<String, Value>>(crate::folder::strip_utf8_bom(&bytes))
            .ok()
    }) else {
        return;
    };
    let mut items: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, collection) in data {
        let name = name.split('@').next().unwrap_or(&name);
        for item in collection["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(key) = item.get(item.len().saturating_sub(40)..) {
                items
                    .entry(key.to_string())
                    .or_default()
                    .push(name.to_string())
            }
        }
    }
    for b in books {
        let hash = format!(
            "{:x}",
            Sha1::digest(format!("/mnt/us/{}", crate::normalize_lpath(&b.path)))
        );
        if let Some(mut names) = items.remove(&hash) {
            names.sort();
            names.dedup();
            b.collections = names;
        }
    }
}

pub(crate) struct Mobi {
    pub(crate) length: u32,
    version: u32,
    acr: String,
    asin: String,
    cde: String,
}

fn word(data: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn cover_filename(id: &str, cde: &str) -> Option<String> {
    [id, cde]
        .iter()
        .all(|v| {
            !v.is_empty()
                && v.len() <= 150
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .then(|| format!("thumbnail_{id}_{cde}_portrait.jpg"))
}

pub(crate) fn cover_for(
    file: &Path,
    format: &str,
    mobi: Option<&Mobi>,
) -> io::Result<Option<String>> {
    if format.eq_ignore_ascii_case("kfx") {
        File::open(file)?;
        return Ok(bindery_formats::kfx_metadata::cover_key(file)
            .and_then(|(id, cde)| cover_filename(&id, &cde)));
    }
    Ok(mobi.and_then(|m| cover_filename(&m.asin, &m.cde)))
}

impl Mobi {
    pub(crate) fn read(path: &Path) -> io::Result<Option<Self>> {
        let mut f = File::open(path)?;
        let mut header = [0; 94];
        if f.read_exact(&mut header).is_err()
            || &header[60..68] != b"BOOKMOBI"
            || u16::from_be_bytes([header[76], header[77]]) < 2
        {
            return Ok(None);
        }
        let start = word(&header, 78).unwrap();
        let end = word(&header, 86).unwrap();
        let Some(len) = end
            .checked_sub(start)
            .filter(|n| (20..=16_777_216).contains(n))
        else {
            return Ok(None);
        };
        let mut first = vec![0; len as usize];
        f.seek(SeekFrom::Start(start.into()))?;
        f.read_exact(&mut first)?;
        if &first[16..20] != b"MOBI" {
            return Ok(None);
        }
        let mut book = Self {
            length: word(&first, 4).unwrap(),
            version: word(&first, 0x68).unwrap_or(1),
            acr: String::from_utf8_lossy(
                header[..32].split(|c| *c == 0).next().unwrap_or_default(),
            )
            .into(),
            asin: String::new(),
            cde: String::new(),
        };
        if word(&first, 0x80).unwrap_or_default() & 0x40 != 0
            && let Some(pos) = word(&first, 20).and_then(|n| (n as usize).checked_add(16))
            && let Some(exth) = first.get(pos..).filter(|v| v.starts_with(b"EXTH"))
        {
            let mut at = 12;
            for _ in 0..word(exth, 8).unwrap_or_default() {
                let (Some(kind), Some(length)) = (word(exth, at), word(exth, at + 4)) else {
                    break;
                };
                let Some(end) = at
                    .checked_add(length as usize)
                    .filter(|e| *e >= at + 8 && *e <= exth.len())
                else {
                    break;
                };
                let value = &exth[at + 8..end];
                if let Some(v) = std::str::from_utf8(value).ok().filter(|v| v.is_ascii()) {
                    match kind {
                        113 => book.asin = v.into(),
                        501 => book.cde = v.into(),
                        _ => (),
                    }
                }
                at = end;
            }
        }
        Ok(Some(book))
    }

    pub(crate) fn apnx(
        &self,
        book: &TransferBook,
        opts: &Value,
        payload: &Path,
    ) -> io::Result<Vec<u8>> {
        let pages = pages::offsets(book, opts, self.length, payload);
        let count = u16::try_from(pages.len())
            .map_err(|_| io::Error::other("Kindle page count exceeds APNX capacity"))?;
        let guid = uuid::Uuid::new_v4().simple().to_string();
        let cde = if self.cde.is_empty() {
            "EBOK"
        } else {
            &self.cde
        };
        let q = |s: &str| serde_json::to_string(s).unwrap();
        let extra = if self.version == 8 {
            format!(
                ",\"format\":\"MOBI_8\",\"fileRevisionId\":\"1\",\"acr\":{}",
                q(&self.acr)
            )
        } else {
            ",\"fileRevisionId\":\"1\"".into()
        };
        let content = format!(
            "{{\"contentGuid\":{},\"asin\":{},\"cdeType\":{}{extra}}}",
            q(&guid[..8]),
            q(&self.asin),
            q(cde)
        );
        let header = format!("{{\"asin\":{},\"pageMap\":\"(1,a,1)\"}}", q(&self.asin));
        let header_len =
            u16::try_from(header.len()).map_err(|_| io::Error::other("Kindle ASIN is too long"))?;
        let mut result = Vec::new();
        for v in [65537, 12 + content.len() as u32, content.len() as u32] {
            result.extend(v.to_be_bytes())
        }
        result.extend(content.as_bytes());
        for v in [1, header_len, count, 32] {
            result.extend(v.to_be_bytes())
        }
        result.extend(header.as_bytes());
        for pos in pages {
            result.extend(pos.to_be_bytes())
        }
        Ok(result)
    }
}

fn has_sidecars(root: &Path) -> bool {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if entry.file_name().to_string_lossy().ends_with(".sdr") {
                    return true;
                }
                dirs.push(entry.path());
            }
        }
    }
    false
}

pub(crate) fn upload(
    root: &Path,
    model: &str,
    product: u16,
    rel: &Path,
    book: &TransferBook,
    payload: &Path,
    settings: &Value,
) -> io::Result<()> {
    let mobi = Mobi::read(payload)?;
    // Thumbnail caching is optional and independent of APNX generation.
    let cover_result = (|| -> io::Result<()> {
        if model == "KINDLE2"
            && let Some(name) = cover_for(payload, &book.format, mobi.as_ref())?
            && let Some(dir) = subdir(root, Path::new("system/thumbnails"), false)?
            && let Some(cover) = covers::thumbnail(&book.file, None, 500, 75)?
        {
            write_at(&dir.join(&name), &cover.jpeg)?;
            let cache = subdir(root, Path::new("amazon-cover-bug"), true)?.unwrap();
            write_at(&cache.join(&name), &cover.jpeg)?;
            crate::diag::record(
                "kindle",
                "cover_ok",
                format_args!("driver={model} file={}", crate::diag::quote(&name)),
            );
        }
        Ok(())
    })();
    let Some(mobi) = mobi else {
        return cover_result;
    };
    let opts = &settings["extra_customization"];
    let make_pages = matches!(
        book.format.to_ascii_lowercase().as_str(),
        "mobi" | "azw3" | "azw" | "prc"
    ) && opts[0].as_bool().unwrap_or(true)
        && mobi.length > 0;
    if make_pages {
        let mut dir = rel.parent().unwrap_or(Path::new("")).to_owned();
        let stem = rel
            .file_stem()
            .ok_or_else(|| io::Error::other("Invalid Kindle filename"))?;
        if (product > 3 || product == 0) && has_sidecars(root) {
            let mut name = stem.to_os_string();
            name.push(".sdr");
            dir.push(name);
        }
        let dest = subdir(root, &dir, true)?
            .unwrap()
            .join(stem)
            .with_added_extension("apnx");
        if opts[4].as_bool().unwrap_or(true) || !dest.exists() {
            let apnx = mobi.apnx(book, opts, payload)?;
            write_at(&dest, &apnx)?;
            crate::diag::record(
                "kindle",
                "apnx_ok",
                format_args!(
                    "driver={model} dest={} bytes={}",
                    crate::diag::quote(&dest.display().to_string()),
                    apnx.len(),
                ),
            );
        }
    }
    cover_result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn build_test_mobi(text_length: u32, records_in: &[(u32, &[u8])]) -> Vec<u8> {
        let mut header = vec![0u8; 94];
        header[..4].copy_from_slice(b"TEST");
        header[60..68].copy_from_slice(b"BOOKMOBI");
        header[76..78].copy_from_slice(&2u16.to_be_bytes());
        let rec0_start: u32 = 94;
        let mut exth = Vec::new();
        exth.extend_from_slice(b"EXTH");
        let mut body = Vec::new();
        for (kind, val) in records_in {
            body.extend_from_slice(&kind.to_be_bytes());
            body.extend_from_slice(&((8 + val.len()) as u32).to_be_bytes());
            body.extend_from_slice(val);
        }
        let exth_len = (12 + body.len()) as u32;
        exth.extend_from_slice(&exth_len.to_be_bytes());
        exth.extend_from_slice(&(records_in.len() as u32).to_be_bytes());
        exth.extend_from_slice(&body);

        let mobi_hdr_len: u32 = 232;
        let mut rec0 = vec![0u8; 16 + mobi_hdr_len as usize];
        rec0[4..8].copy_from_slice(&text_length.to_be_bytes());
        rec0[16..20].copy_from_slice(b"MOBI");
        rec0[20..24].copy_from_slice(&mobi_hdr_len.to_be_bytes());
        rec0[0x68..0x6c].copy_from_slice(&6u32.to_be_bytes());
        rec0[0x80..0x84].copy_from_slice(&0x40u32.to_be_bytes());
        rec0.extend_from_slice(&exth);

        let rec0_end = rec0_start + rec0.len() as u32;
        header[78..82].copy_from_slice(&rec0_start.to_be_bytes());
        header[86..90].copy_from_slice(&rec0_end.to_be_bytes());
        let mut out = header;
        out.extend_from_slice(&rec0);
        out
    }

    fn build_mobi_with_exth(records_in: &[(u32, &[u8])]) -> Vec<u8> {
        build_test_mobi(1024, records_in)
    }

    #[test]
    fn sidecar_detection_includes_hidden_folders_but_skips_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join("Book.sdr")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.path().join("link.sdr")).unwrap();
        assert!(!has_sidecars(root.path()));
        fs::create_dir_all(root.path().join("documents/.library/Book.sdr")).unwrap();
        assert!(has_sidecars(root.path()));
    }

    #[test]
    fn kindle_thumbnail_identity_uses_exth_113_only() {
        let dir = tempfile::tempdir().unwrap();
        let only_504 = dir.path().join("only504.azw3");
        fs::write(
            &only_504,
            build_mobi_with_exth(&[(504, b"B00ASIN504"), (501, b"EBOK")]),
        )
        .unwrap();
        let m = Mobi::read(&only_504).unwrap().unwrap();
        assert!(m.asin.is_empty());
        assert_eq!(m.cde, "EBOK");

        let both = dir.path().join("both.azw3");
        fs::write(
            &both,
            build_mobi_with_exth(&[(504, b"B00FALLBACK"), (113, b"B00PRIMARY"), (501, b"EBOK")]),
        )
        .unwrap();
        let m2 = Mobi::read(&both).unwrap().unwrap();
        assert_eq!(m2.asin, "B00PRIMARY");
    }

    #[test]
    fn apnx_methods_match_stock_calibre_920_offsets() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.mobi");
        let html = format!(
            "<html><p>{}</p><mbp:pagebreak/><p>Hello</p><mbp:pagebreak/></html>",
            "abc".repeat(800)
        );
        let mut data = build_mobi_with_exth(&[]);
        let start = word(&data, 78).unwrap() as usize;
        data[start..start + 2].copy_from_slice(&1u16.to_be_bytes());
        data[start + 8..start + 10].copy_from_slice(&1u16.to_be_bytes());
        data.truncate(word(&data, 86).unwrap() as usize);
        data.extend_from_slice(html.as_bytes());
        fs::write(&file, data).unwrap();
        let mut book = TransferBook {
            file: file.clone(),
            format: "mobi".into(),
            metadata: json!({"#method":"PAGEBREAK"}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let opts = json!([true, "accurate", "#count", "#method"]);
        let len = html.len() as u32;
        assert_eq!(pages::offsets(&book, &opts, len, &file), [2429, 2457]);
        book.metadata["#method"] = Value::Null;
        assert_eq!(pages::offsets(&book, &opts, len, &file), [5, 2248]);
        book.metadata["#count"] = json!(2);
        assert_eq!(pages::offsets(&book, &opts, len, &file), [0, len / 2]);
    }

    #[test]
    fn collections_strips_utf8_bom_from_collections_json() {
        let dir = tempfile::tempdir().unwrap();
        let system = dir.path().join("system");
        fs::create_dir_all(&system).unwrap();
        let hash = format!("{:x}", Sha1::digest("/mnt/us/documents/Dune.azw3"));
        let mut payload = b"\xEF\xBB\xBF".to_vec();
        payload.extend_from_slice(
            serde_json::json!({
                "SciFi@en-US": {"items": [format!("*{hash}")]}
            })
            .to_string()
            .as_bytes(),
        );
        fs::write(system.join("collections.json"), payload).unwrap();

        let mut books = vec![
            DeviceBook::from_metadata(&serde_json::json!({
                "lpath": "documents/Dune.azw3",
                "title": "Dune",
                "authors": ["Frank Herbert"]
            }))
            .unwrap(),
        ];
        collections(dir.path(), &mut books);
        assert_eq!(books[0].collections, vec!["SciFi"]);
    }
}
