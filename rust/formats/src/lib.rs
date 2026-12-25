//! Native conversion and metadata APIs powered by `ebook-rs`.
#![forbid(unsafe_code)]

pub mod annotations;
pub mod cover;
pub mod huff;
pub mod kfx_metadata;
pub mod languages;

pub use ebook_rs;
/// XML document parser shared by ebook packages and device catalogues.
pub use roxmltree as xml;

#[path = "../../shared/config.rs"]
mod config;
mod docx_metadata;
mod edit;
mod fb2_metadata;
mod kindle_authors;
mod kindle_metadata;
mod metadata;
mod odt_metadata;
mod pdb_metadata;
mod pdf_metadata;
mod rtf_metadata;
mod search_text;

pub use edit::{edit_epub, join_authors, split_authors, split_identifier_pairs};
pub use metadata::{
    BookMetadata, epub_has_encrypted_content, opf_metadata as metadata_from_opf_node,
    package_path as epub_package_path, parse_xml_dtd, read_metadata, read_opf_text,
    resolve as resolve_package_href,
};
pub use search_text::searchable_text;

use ebook_rs::{
    Book, BookTransform, CbzBook, ConversionOptions, EbookError, Fb2Book, RegexReplaceTransform,
    SmartTypographyTransform, StripEmptyParagraphsTransform, TransformPipeline, TxtBook,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Seek, Write},
    path::Path,
};

/// Decode an ebook XML resource using its BOM and encoding declaration.
pub fn decode_xml_text(bytes: &[u8], name: &str) -> Result<String, String> {
    metadata::decode_xml(bytes, name).map(|(text, _)| text)
}

/// Escape text for XML 1.0 element content and attribute values, filtering out
/// invalid XML 1.0 control characters and noncharacters (`\u{fffe}`, `\u{ffff}`).
pub fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}') => out.push(c),
            _ => {}
        }
    }
    out
}

/// All input formats supported natively by `ebook-rs` (plus zipped FictionBook `fbz`,
/// embedded-PDF `azw4`, and HUFF/CDIC-compressed MOBI).
pub const INPUT_FORMATS: &[&str] = &[
    "adoc", "asciidoc", "azw", "azw3", "azw4", "cbz", "docm", "docx", "epub", "fb2", "fbz", "htm",
    "html", "htmlz", "kepub", "kfx", "latex", "lit", "markdown", "md", "mobi", "odt", "oeb",
    "oebzip", "opf", "org", "pdb", "pdf", "pmlz", "pobi", "pptx", "prc", "rb", "rst", "rtf",
    "shtm", "shtml", "tcr", "tex", "text", "txt", "txtz", "typ", "typst", "xhtm", "xhtml", "zip",
];

/// All canonical output formats supported natively by `ebook-rs`.
pub const OUTPUT_FORMATS: &[&str] = &[
    "adoc", "azw3", "docx", "epub", "fb2", "html", "htmlz", "kepub", "kfx", "lit", "md", "mobi",
    "odt", "oeb", "oebzip", "org", "pdb", "pdf", "pmlz", "pptx", "rb", "rst", "rtf", "tcr", "tex",
    "txt", "txtz", "typ", "zip",
];

/// Normalize an output format or file extension (including `ebook-rs` aliases such as
/// `typst`, `markdown`, `asciidoc`, `latex`, `htm`, `xhtml`, `epub3`) to its canonical
/// entry in [`OUTPUT_FORMATS`].
pub fn canonical_output_format(ext: &str) -> Option<&'static str> {
    let lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let mapped = match lower.as_str() {
        "epub3" => "epub",
        "kepub.epub" => "kepub",
        "htm" | "xhtml" => "html",
        "markdown" => "md",
        "asciidoc" => "adoc",
        "latex" => "tex",
        "typst" => "typ",
        other => other,
    };
    OUTPUT_FORMATS.iter().copied().find(|&f| f == mapped)
}

/// Options passed directly to `ebook-rs`'s `TransformPipeline` and `ConversionOptions`.
#[derive(Clone, Debug, Default)]
pub struct ConvertOptions {
    pub extra_css: Option<String>,
    pub smarten_punctuation: bool,
    pub remove_paragraph_spacing: bool,
    pub search_replace: Vec<(String, String)>,
    pub pdf_page_width: Option<f32>,
    pub pdf_page_height: Option<f32>,
    pub pdf_margin: Option<f32>,
    pub pdf_font_size: Option<f32>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub cover_image: Option<(Vec<u8>, String)>,
}

pub(crate) fn format(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".kepub.epub") {
        return Ok("kepub".to_owned());
    }
    path.extension()
        .and_then(|v| v.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Choose a filename with a book format extension.".to_owned())
}

fn validate_conversion_formats(
    source: &Path,
    destination: &Path,
) -> Result<(String, &'static str), String> {
    let input = format(source)?;
    let output_raw = format(destination)?;
    let output = canonical_output_format(&output_raw)
        .ok_or_else(|| format!("Unsupported output format: {output_raw}"))?;
    if !INPUT_FORMATS.contains(&input.as_str()) {
        return Err(format!("Unsupported input format: {input}"));
    }
    if output == "oeb" && destination.is_dir() {
        let dir = destination.canonicalize().map_err(|e| e.to_string())?;
        if source
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(&dir)
        {
            return Err("Choose an OEB folder outside the source book.".into());
        }
    }
    Ok((input, output))
}

fn ebook_rs_export_format(output: &str) -> &str {
    if output == "oebzip" { "oeb" } else { output }
}

pub(crate) fn destination_parent(destination: &Path) -> &Path {
    destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn write_file_atomic(
    destination: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<(), String>,
) -> Result<(), String> {
    let mut tmp = tempfile::NamedTempFile::new_in(destination_parent(destination))
        .map_err(|e| e.to_string())?;
    write(tmp.as_file_mut())?;
    tmp.as_file_mut().flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    write_file_atomic(destination, |out| {
        out.write_all(bytes).map_err(|e| e.to_string())
    })
}

// A directory swap removes the entire old tree. A content.opf alone is not
// proof that every file in the folder belongs to the exported book.
fn check_oeb_destination(dir: &Path) -> io::Result<()> {
    let invalid =
        || io::Error::other("Choose an empty folder or an OEB export without unrelated files.");
    if fs::read_dir(dir)?.next().transpose()?.is_none() {
        return Ok(());
    }
    let opf = dir.join("content.opf");
    if dir.join("metadata.db").try_exists()?
        || !fs::symlink_metadata(&opf).is_ok_and(|m| m.is_file())
    {
        return Err(invalid());
    }
    let text = read_opf_text(fs::File::open(&opf)?)?;
    let doc = metadata::parse_xml_dtd(&text).map_err(io::Error::other)?;
    let manifest = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("manifest"))
        .ok_or_else(invalid)?;
    let mut files = std::collections::HashSet::from([opf]);
    for item in manifest.children().filter(|n| n.has_tag_name("item")) {
        if let Some(path) = item
            .attribute("href")
            .and_then(|s| metadata::resolve("content.opf", s))
        {
            files.insert(dir.join(path));
        }
    }
    let mut pending = vec![dir.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() && files.iter().any(|f| f.starts_with(&path)) {
                pending.push(path);
            } else if !kind.is_file() || !files.contains(&path) {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

fn replace_path_atomic(staged: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination_parent(destination);
    let backup_dir = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let backup_path = backup_dir.path().join("previous");
    let had_existing = match fs::symlink_metadata(destination) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err("Choose an empty folder or an existing OEB export.".into());
            }
            check_oeb_destination(destination).map_err(|e| e.to_string())?;
            fs::rename(destination, &backup_path)
                .map_err(|e| format!("Could not stage existing OEB destination: {e}"))?;
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    if let Err(err) = fs::rename(staged, destination) {
        if had_existing && let Err(restore) = fs::rename(&backup_path, destination) {
            let _ = backup_dir.keep();
            return Err(format!(
                "Could not save OEB directory ({err}) or restore it ({restore}). Previous files are at {}",
                backup_path.display()
            ));
        }
        return Err(format!("Could not save OEB directory: {err}"));
    }
    drop(backup_dir);
    Ok(())
}

fn open_azw4(path: &Path) -> Result<Book, String> {
    const AZW4_LIMIT: u64 = 256 * 1024 * 1024;
    let file =
        fs::File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    if file.metadata().map_err(|e| e.to_string())?.len() > AZW4_LIMIT {
        return Err("AZW4 file exceeds the size limit".into());
    }
    let mut raw = Vec::new();
    file.take(AZW4_LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > AZW4_LIMIT {
        return Err("AZW4 file exceeds the size limit".into());
    }
    let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("eBook");
    if raw.starts_with(b"%PDF-") {
        return Book::from_bytes_with_title(&raw, title)
            .map_err(|e| format!("Could not open {}: {e}", path.display()));
    }
    let mut scan_from = 0usize;
    if raw.len() >= 78 && &raw[60..68] == b"BOOKMOBI" {
        let count = usize::from(u16::from_be_bytes([raw[76], raw[77]]));
        if count > 0 && raw.len() >= 78 + count * 8 {
            let rec0_start = u32::from_be_bytes(raw[78..82].try_into().unwrap()) as usize;
            if let Some(enc_start) = rec0_start.checked_add(12)
                && let Some(enc_end) = rec0_start.checked_add(14)
                && let Some(enc) = raw.get(enc_start..enc_end)
                && enc != [0, 0]
            {
                return Err("This AZW4 book is encrypted and cannot be converted.".into());
            }
            if count > 1 {
                let rec1_start = u32::from_be_bytes(raw[86..90].try_into().unwrap()) as usize;
                if rec1_start < raw.len() {
                    scan_from = rec1_start;
                }
            }
        }
    }
    let pdf_rel = raw[scan_from..]
        .windows(5)
        .position(|w| w == b"%PDF-")
        .ok_or_else(|| format!("No embedded PDF found in {}", path.display()))?;
    let pdf_start = scan_from + pdf_rel;
    let eof_rel = raw[pdf_start..]
        .windows(5)
        .rposition(|w| w == b"%%EOF")
        .ok_or_else(|| format!("Truncated embedded PDF in {}", path.display()))?;
    let mut pdf_end = pdf_start + eof_rel + 5;
    while matches!(raw.get(pdf_end), Some(b'\r' | b'\n')) {
        pdf_end += 1;
    }
    Book::from_bytes_with_title(&raw[pdf_start..pdf_end], title)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
}

fn try_open_huff_mobi(path: &Path) -> Result<Option<Book>, String> {
    const MOBI_LIMIT: u64 = 256 * 1024 * 1024;
    const TEXT_LIMIT: usize = 64 * 1024 * 1024;
    const DICT_LIMIT: usize = 32 * 1024 * 1024;
    let mut file =
        fs::File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if !(86..=MOBI_LIMIT).contains(&file_len) {
        return Ok(None);
    }
    let mut hdr = [0u8; 86];
    if file.read_exact(&mut hdr).is_err() || &hdr[60..68] != b"BOOKMOBI" {
        return Ok(None);
    }
    let count = usize::from(u16::from_be_bytes([hdr[76], hdr[77]]));
    let dir_end = 78 + count * 8;
    let rec0_off = u64::from(u32::from_be_bytes([hdr[78], hdr[79], hdr[80], hdr[81]]));
    if count < 4
        || (dir_end as u64) > file_len
        || rec0_off < (dir_end as u64)
        || rec0_off.saturating_add(2) > file_len
    {
        return Ok(None);
    }
    let mut comp = [0u8; 2];
    if file.seek(io::SeekFrom::Start(rec0_off)).is_err()
        || file.read_exact(&mut comp).is_err()
        || u16::from_be_bytes(comp) != 0x4448
    {
        return Ok(None);
    }
    file.seek(io::SeekFrom::Start(0))
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    file.take(MOBI_LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > MOBI_LIMIT || raw.get(60..68) != Some(b"BOOKMOBI") {
        return Ok(None);
    }
    let count = usize::from(u16::from_be_bytes([raw[76], raw[77]]));
    let dir_end = 78 + count * 8;
    if count < 4 || dir_end > raw.len() {
        return Ok(None);
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for i in 0..count {
        offsets.push(u32::from_be_bytes(raw[78 + i * 8..82 + i * 8].try_into().unwrap()) as usize);
    }
    offsets.push(raw.len());
    if offsets[0] < dir_end || !offsets.is_sorted() {
        return Ok(None);
    }
    let rec0 = &raw[offsets[0]..offsets[1]];
    if rec0.len() < 120 {
        return Ok(None);
    }
    let compression = u16::from_be_bytes([rec0[0], rec0[1]]);
    if compression != 0x4448 {
        return Ok(None);
    }
    if rec0[12..14] != [0, 0] {
        return Err("This Kindle book is encrypted and cannot be converted.".into());
    }
    let text_length = u32::from_be_bytes(rec0[4..8].try_into().unwrap()) as usize;
    let text_records = usize::from(u16::from_be_bytes([rec0[8], rec0[9]]));
    if text_records == 0 || text_records >= count || text_length > TEXT_LIMIT {
        return Err("Invalid HUFF/CDIC Kindle text record table.".into());
    }
    let header_len = u32::from_be_bytes(rec0[20..24].try_into().unwrap());
    let has_flags = rec0.len() >= 244 && header_len >= 228;
    let flags = if has_flags {
        u32::from_be_bytes(rec0[240..244].try_into().unwrap())
    } else {
        0
    };
    let huff_start = u32::from_be_bytes(rec0[112..116].try_into().unwrap()) as usize;
    let huff_count = u32::from_be_bytes(rec0[116..120].try_into().unwrap()) as usize;
    if huff_start <= text_records
        || huff_count < 2
        || huff_start.checked_add(huff_count).is_none_or(|e| e > count)
    {
        return Err("Invalid HUFF/CDIC dictionary range.".into());
    }
    let mut dict_records = Vec::with_capacity(huff_count);
    let mut dict_budget = DICT_LIMIT;
    for i in huff_start..huff_start + huff_count {
        let slice = &raw[offsets[i]..offsets[i + 1]];
        dict_budget = dict_budget
            .checked_sub(slice.len())
            .ok_or("HUFF/CDIC dictionary exceeds the size limit.")?;
        dict_records.push(slice.to_vec());
    }
    let dict = huff::Dictionary::load(&dict_records)
        .ok_or("Invalid HUFF/CDIC dictionary in Kindle book.")?;

    let mut unpacked_records = Vec::with_capacity(text_records);
    let mut total_unpacked = 0usize;
    let mut budget = text_length
        .max(raw.len())
        .min(TEXT_LIMIT)
        .saturating_mul(4)
        .saturating_add(4096);
    for i in 1..=text_records {
        let data = huff::strip_mobi_trailers(&raw[offsets[i]..offsets[i + 1]], flags)
            .ok_or("Invalid MOBI trailer.")?;
        let mut out = Vec::new();
        let remaining_limit = TEXT_LIMIT
            .checked_sub(total_unpacked)
            .ok_or("Decompressed MOBI text exceeds the size limit.")?;
        dict.unpack(data, &mut out, remaining_limit, &mut budget, 32)
            .ok_or("Could not decompress HUFF/CDIC Kindle text records.")?;
        total_unpacked += out.len();
        unpacked_records.push(out);
    }

    // Rebuild an in-memory uncompressed BOOKMOBI so ebook-rs preserves EXTH, images, and TOC.
    let mut new_rec0 = rec0.to_vec();
    new_rec0[0..2].copy_from_slice(&1u16.to_be_bytes());
    if let Ok(unpacked_u32) = u32::try_from(total_unpacked) {
        new_rec0[4..8].copy_from_slice(&unpacked_u32.to_be_bytes());
    }
    if has_flags {
        new_rec0[240..244].copy_from_slice(&0u32.to_be_bytes());
    }
    let gap = &raw[dir_end..offsets[0]];
    let mut rebuilt = Vec::with_capacity(raw.len() + total_unpacked);
    rebuilt.extend_from_slice(&raw[..dir_end]);
    rebuilt.extend_from_slice(gap);
    for i in 0..count {
        let pos = u32::try_from(rebuilt.len()).map_err(|_| "Rebuilt Kindle book exceeds 4 GiB")?;
        rebuilt[78 + i * 8..82 + i * 8].copy_from_slice(&pos.to_be_bytes());
        if i == 0 {
            rebuilt.extend_from_slice(&new_rec0);
        } else if i <= text_records {
            rebuilt.extend_from_slice(&unpacked_records[i - 1]);
        } else {
            rebuilt.extend_from_slice(&raw[offsets[i]..offsets[i + 1]]);
        }
    }
    let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("eBook");
    Book::from_bytes_with_title(&rebuilt, title)
        .map(Some)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
}

fn decode_html_bytes(bytes: &[u8]) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return enc
            .decode_without_bom_handling(&bytes[bom..])
            .0
            .into_owned();
    }
    static XML_ENC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)<\?xml\b[^>]*\bencoding\s*=\s*["']([^"']+)["']"#).unwrap()
    });
    static META_CHARSET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)<meta\b[^>]*\bcharset\s*=\s*["']?\s*([a-z0-9._-]+)"#).unwrap()
    });
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    if let Some(label) = XML_ENC
        .captures(&head)
        .or_else(|| META_CHARSET.captures(&head))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim())
        && let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes())
        && enc != encoding_rs::UTF_16LE
        && enc != encoding_rs::UTF_16BE
    {
        return enc.decode(bytes).0.into_owned();
    }
    ebook_rs::decode_bytes_with_encoding(bytes, None)
}

fn upper_oebps_prefix(path: &str) -> Option<String> {
    (path.len() > 6
        && path.as_bytes()[..6].eq_ignore_ascii_case(b"oebps/")
        && !path.starts_with("OEBPS/"))
    .then(|| format!("OEBPS/{}", &path[6..]))
}

fn normalize_toc_oebps_case(points: &mut [ebook_rs::nav::NavPoint]) {
    for point in points {
        if let Some(new) = upper_oebps_prefix(&point.full_path) {
            point.full_path = new;
        }
        normalize_toc_oebps_case(&mut point.subitems);
    }
}

/// Normalize non-uppercase `oebps/` archive keys to `OEBPS/` so `ebook-rs`'s EPUB 3,
/// KEPUB, OEB, OEBZIP, and KFX exporters keep archive, OPF, section, and TOC paths aligned.
fn normalize_archive_oebps_case(book: &mut Book) {
    if book.archive().is_lazy() {
        return;
    }
    let to_rename: Vec<String> = book
        .archive()
        .list_files()
        .into_iter()
        .filter(|p| upper_oebps_prefix(p).is_some())
        .collect();
    if to_rename.is_empty() {
        return;
    }
    for old in to_rename {
        if let Some(new) = upper_oebps_prefix(&old)
            && !book.archive().files().contains_key(&new)
            && let Some(bytes) = book.archive_mut().remove(&old)
        {
            book.archive_mut().insert(&new, bytes);
        }
    }
    let opf = book.opf_mut();
    if let Some(new) = upper_oebps_prefix(&opf.opf_path) {
        opf.opf_path = new;
    }
    if opf.opf_dir.eq_ignore_ascii_case("oebps") && opf.opf_dir != "OEBPS" {
        opf.opf_dir = "OEBPS".to_owned();
    } else if let Some(new) = upper_oebps_prefix(&opf.opf_dir) {
        opf.opf_dir = new;
    }
    if let Some(new) = opf
        .metadata
        .cover_href
        .as_deref()
        .and_then(upper_oebps_prefix)
    {
        opf.metadata.cover_href = Some(new);
    }
    for item in opf.manifest.values_mut() {
        if let Some(new) = upper_oebps_prefix(&item.full_path) {
            item.full_path = new;
        }
    }
    for spine_item in &mut opf.spine {
        if let Some(new) = upper_oebps_prefix(&spine_item.href) {
            spine_item.href = new;
        }
    }
    for guide_item in &mut opf.guide {
        if let Some(new) = upper_oebps_prefix(&guide_item.full_path) {
            guide_item.full_path = new;
        }
    }
    for sec in book.sections_mut() {
        if let Some(new) = upper_oebps_prefix(&sec.full_path) {
            sec.full_path = new;
        }
    }
    normalize_toc_oebps_case(book.toc_mut());
}

pub(crate) fn open_ebook_rs(path: &Path, ext: &str) -> Result<Book, String> {
    let open_err = |e: EbookError| format!("Could not open {}: {e}", path.display());
    let read_bytes =
        || fs::read(path).map_err(|e| format!("Could not open {}: {e}", path.display()));
    let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("eBook");
    let mut book = match ext {
        "fbz" => {
            const FBZ_LIMIT: u64 = 64 * 1024 * 1024;
            let mut archive = zip::ZipArchive::new(
                fs::File::open(path)
                    .map_err(|e| format!("Could not open {}: {e}", path.display()))?,
            )
            .map_err(|e| format!("Invalid FBZ archive {}: {e}", path.display()))?;
            let name = fb2_metadata::find_fbz_entry(&mut archive, true)?
                .ok_or_else(|| format!("No .fb2 entry found in {}", path.display()))?;
            let bytes = metadata::entry(&mut archive, &name, FBZ_LIMIT)?;
            let decoded = decode_xml_text(&bytes, "FictionBook")?;
            Fb2Book::parse(decoded.as_bytes()).map_err(open_err)?
        }
        "fb2" => {
            let bytes = read_bytes()?;
            let decoded = decode_xml_text(&bytes, "FictionBook")?;
            Fb2Book::parse(decoded.as_bytes()).map_err(open_err)?
        }
        "cbz" => CbzBook::parse(&read_bytes()?, title).map_err(open_err)?,
        "md" | "markdown" => {
            let decoded = ebook_rs::decode_bytes_with_encoding(&read_bytes()?, None);
            TxtBook::parse(decoded.as_bytes(), title, true).map_err(open_err)?
        }
        "txt" | "text" => {
            let decoded = ebook_rs::decode_bytes_with_encoding(&read_bytes()?, None);
            TxtBook::parse(decoded.as_bytes(), title, false).map_err(open_err)?
        }
        "htm" | "html" | "shtm" | "shtml" | "xhtm" | "xhtml" => {
            let decoded = decode_html_bytes(&read_bytes()?);
            ebook_rs::formats::parse_html(decoded.as_bytes(), title).map_err(open_err)?
        }
        "opf" => {
            let resolved = if path.parent().is_some_and(|p| p.as_os_str().is_empty()) {
                std::borrow::Cow::Owned(Path::new(".").join(path))
            } else {
                std::borrow::Cow::Borrowed(path)
            };
            Book::from_file(resolved.as_ref()).map_err(open_err)?
        }
        "kfx" => {
            kfx_metadata::check_kfx_content(path)?;
            Book::from_file(path).map_err(open_err)?
        }
        "azw4" => open_azw4(path)?,
        "mobi" | "azw" | "azw3" | "prc" | "pobi" => {
            if let Some(book) = try_open_huff_mobi(path)? {
                book
            } else {
                Book::from_file(path).map_err(open_err)?
            }
        }
        _ => Book::from_file(path).map_err(open_err)?,
    };
    normalize_archive_oebps_case(&mut book);
    Ok(book)
}

fn extract_oeb_zip_atomic(bytes: &[u8], destination: &Path) -> Result<(), String> {
    let dir = tempfile::tempdir_in(destination_parent(destination)).map_err(|e| e.to_string())?;
    let staged = dir.path().join("book");
    fs::create_dir_all(&staged).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            return Err("Invalid OEB archive path".to_owned());
        };
        let out_path = staged.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = fs::File::create(&out_path).map_err(|e| e.to_string())?;
            io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        }
    }
    replace_path_atomic(&staged, destination)
}

fn escape_close_style(css: &str) -> String {
    static CLOSE_STYLE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)</style").unwrap());
    CLOSE_STYLE.replace_all(css, r"\3c /style").into_owned()
}

fn sanitize_extra_css(css: &str) -> String {
    let safe = escape_close_style(css).replace("]]>", r"]]\3e ");
    if safe.contains('<') || safe.contains('&') {
        format!("/*<![CDATA[*/\n{safe}\n/*]]>*/")
    } else {
        safe
    }
}

/// Convert Python-style regex replacement syntax (`\1`, `\g<1>`, `\g<name>`, literal `$`,
/// octal escapes `\0`/`\ooo`) into Rust `regex` crate replacement syntax (`${1}`, `${name}`, `$$`).
fn python_replacement_to_rust(replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len());
    let chars: Vec<char> = replacement.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '$' => {
                out.push_str("$$");
                i += 1;
            }
            '\\' if i + 1 < chars.len() => match chars[i + 1] {
                '\\' => {
                    out.push('\\');
                    i += 2;
                }
                '$' => {
                    out.push_str("\\$$");
                    i += 2;
                }
                'n' => {
                    out.push('\n');
                    i += 2;
                }
                'r' => {
                    out.push('\r');
                    i += 2;
                }
                't' => {
                    out.push('\t');
                    i += 2;
                }
                'g' if i + 2 < chars.len() && chars[i + 2] == '<' => {
                    if let Some(close) = chars[i + 3..].iter().position(|&c| c == '>') {
                        let name: String = chars[i + 3..i + 3 + close].iter().collect();
                        if !name.is_empty()
                            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        {
                            out.push_str("${");
                            out.push_str(&name);
                            out.push('}');
                            i += 4 + close;
                            continue;
                        }
                    }
                    out.push('\\');
                    i += 1;
                }
                c if c.is_ascii_digit() => {
                    if c == '0' {
                        let mut j = i + 1;
                        while j < chars.len() && matches!(chars[j], '0'..='7') && j - (i + 1) < 3 {
                            j += 1;
                        }
                        let oct: String = chars[i + 1..j].iter().collect();
                        if let Ok(code) = u32::from_str_radix(&oct, 8)
                            && let Some(ch) = char::from_u32(code)
                        {
                            if ch == '$' {
                                out.push_str("$$");
                            } else {
                                out.push(ch);
                            }
                        }
                        i = j;
                    } else if i + 3 < chars.len()
                        && matches!(chars[i + 1], '0'..='3')
                        && matches!(chars[i + 2], '0'..='7')
                        && matches!(chars[i + 3], '0'..='7')
                    {
                        let oct: String = chars[i + 1..i + 4].iter().collect();
                        if let Ok(code) = u32::from_str_radix(&oct, 8)
                            && let Some(ch) = char::from_u32(code)
                        {
                            if ch == '$' {
                                out.push_str("$$");
                            } else {
                                out.push(ch);
                            }
                        }
                        i += 4;
                    } else {
                        let mut j = i + 1;
                        while j < chars.len() && chars[j].is_ascii_digit() && j - (i + 1) < 2 {
                            j += 1;
                        }
                        let digits: String = chars[i + 1..j].iter().collect();
                        out.push_str("${");
                        out.push_str(&digits);
                        out.push('}');
                        i = j;
                    }
                }
                other => {
                    out.push('\\');
                    out.push(other);
                    i += 2;
                }
            },
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Scan HTML5 head-content elements immediately following `<head...>` (respecting quoted
/// attributes and self-closing tags) to find where an omitted `</head>` belongs.
fn find_omitted_head_end(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if s[i..].starts_with("<!--") {
            match s[i + 4..].find("-->") {
                Some(end) => {
                    i += 4 + end + 3;
                    continue;
                }
                None => return s.len(),
            }
        }
        if bytes[i] != b'<' {
            break;
        }
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let inner = &s[i + 1..j];
        let trimmed = inner.trim();
        let self_closing = trimmed.ends_with('/');
        let tag_end = trimmed
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(trimmed.len());
        let tag = trimmed[..tag_end].to_ascii_lowercase();
        match tag.as_str() {
            "meta" | "link" | "base" => i = j + 1,
            "title" | "style" | "script" | "noscript" => {
                if self_closing {
                    i = j + 1;
                } else {
                    let close_pat = format!("</{tag}");
                    let rest_lower = s[j + 1..].to_ascii_lowercase();
                    let mut search_from = 0;
                    let mut found_end = None;
                    while let Some(rel_start) = rest_lower[search_from..].find(&close_pat) {
                        let abs_after = j + 1 + search_from + rel_start + close_pat.len();
                        let boundary_ok = s
                            .as_bytes()
                            .get(abs_after)
                            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
                        if boundary_ok && let Some(rel_gt) = s[abs_after..].find('>') {
                            found_end = Some(abs_after + rel_gt + 1);
                            break;
                        }
                        search_from += rel_start + close_pat.len();
                    }
                    let Some(next_i) = found_end else {
                        break;
                    };
                    i = next_i;
                }
            }
            _ => break,
        }
    }
    i
}

/// Ensure every section has a literal `</head>` tag (and a lowercase `<html` or `<body`
/// wrapper so `ebook-rs` does not wrap `<head><style>` inside `<body>`) before `extra_css`
/// injection via `rfind("</head>")`.
struct EnsureHeadTransform;

impl BookTransform for EnsureHeadTransform {
    fn name(&self) -> &str {
        "ensure_head"
    }

    fn transform(&self, book: &mut Book) -> Result<(), EbookError> {
        static SELF_CLOSING_HEAD: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)<head((?:\s+[^>]*)?)/>").unwrap());
        static OPEN_HEAD: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)<head((?:\s+[^>]*)?)>").unwrap());
        static CLOSE_HEAD: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)</head\s*>").unwrap());
        static OPEN_HTML: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)<html(\b[^>]*)>").unwrap());
        static CLOSE_HTML: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)</html\s*>").unwrap());
        static OPEN_BODY: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)<body(\b[^>]*)>").unwrap());
        static CLOSE_BODY: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)</body\s*>").unwrap());
        static PREAMBLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?is)^(?:\s|<!--.*?-->|<\?.*?\?>|<!DOCTYPE\b(?:[^>\[]|\[[^\]]*\])*>)*",
            )
            .unwrap()
        });
        static STARTS_BODY: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^<body\b").unwrap());
        for sec in book.sections_mut() {
            if sec.raw_html.contains("</head>")
                && (sec.raw_html.contains("<html") || sec.raw_html.contains("<body"))
            {
                continue;
            }
            let mut updated = if sec.raw_html.contains("</head>") {
                sec.raw_html.clone()
            } else if SELF_CLOSING_HEAD.is_match(&sec.raw_html) {
                SELF_CLOSING_HEAD
                    .replace(&sec.raw_html, "<head$1></head>")
                    .into_owned()
            } else if CLOSE_HEAD.is_match(&sec.raw_html) {
                let normalized = OPEN_HEAD.replace_all(&sec.raw_html, "<head$1>");
                CLOSE_HEAD.replace_all(&normalized, "</head>").into_owned()
            } else if let Some(hm) = OPEN_HEAD.find(&sec.raw_html) {
                let split = hm.end() + find_omitted_head_end(&sec.raw_html[hm.end()..]);
                let normalized = OPEN_HEAD.replace(&sec.raw_html[..split], "<head$1>");
                format!("{normalized}</head>{}", &sec.raw_html[split..])
            } else if let Some(m) = OPEN_HTML.find(&sec.raw_html) {
                let mut out = String::with_capacity(sec.raw_html.len() + 13);
                out.push_str(&sec.raw_html[..m.end()]);
                out.push_str("<head></head>");
                out.push_str(&sec.raw_html[m.end()..]);
                out
            } else {
                let split = PREAMBLE.find(&sec.raw_html).map_or(0, |m| m.end());
                let (preamble, rest) = sec.raw_html.split_at(split);
                if STARTS_BODY.is_match(rest) {
                    format!(
                        "{preamble}<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head>{rest}</html>"
                    )
                } else {
                    format!(
                        "{preamble}<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head><body>{rest}</body></html>"
                    )
                }
            };
            if !updated.contains("<html") && !updated.contains("<body") {
                if OPEN_HTML.is_match(&updated) {
                    let s = OPEN_HTML.replace(&updated, "<html$1>");
                    let s = CLOSE_HTML.replace_all(&s, "</html>");
                    let s = OPEN_BODY.replace_all(&s, "<body$1>");
                    updated = CLOSE_BODY.replace_all(&s, "</body>").into_owned();
                } else {
                    let split = PREAMBLE.find(&updated).map_or(0, |m| m.end());
                    let (preamble, rest) = updated.split_at(split);
                    updated = if let Some(end_head) = rest.rfind("</head>") {
                        let (head_part, after_head) = rest.split_at(end_head + "</head>".len());
                        if STARTS_BODY.is_match(after_head.trim_start()) {
                            format!(
                                "{preamble}<html xmlns=\"http://www.w3.org/1999/xhtml\">{head_part}{after_head}</html>"
                            )
                        } else {
                            format!(
                                "{preamble}<html xmlns=\"http://www.w3.org/1999/xhtml\">{head_part}<body>{after_head}</body></html>"
                            )
                        }
                    } else {
                        format!(
                            "{preamble}<html xmlns=\"http://www.w3.org/1999/xhtml\"><head></head><body>{rest}</body></html>"
                        )
                    };
                }
            }
            sec.raw_html = updated.clone();
            sec.processed_html = updated;
        }
        Ok(())
    }
}

/// Register `extra_css` as a manifest CSS resource for HTML/HTMLZ/ZIP outputs, where
/// `ebook-rs` strips `<head>` and collects CSS exclusively from `book.opf().manifest`.
struct AppendManifestCssTransform(String);

impl BookTransform for AppendManifestCssTransform {
    fn name(&self) -> &str {
        "append_manifest_css"
    }

    fn transform(&self, book: &mut Book) -> Result<(), EbookError> {
        let path = "\u{10ffff}_bindery_extra.css";
        book.archive_mut().insert(path, self.0.as_bytes().to_vec());
        book.opf_mut().manifest.insert(
            "bindery_extra_css".to_owned(),
            ebook_rs::metadata::ManifestItem {
                id: "bindery_extra_css".to_owned(),
                href: path.to_owned(),
                full_path: path.to_owned(),
                media_type: "text/css".to_owned(),
                properties: Vec::new(),
                fallback: None,
                media_overlay: None,
            },
        );
        Ok(())
    }
}

/// Attach `extra_css` as a linked archive stylesheet in `<head>` for `mobi`/`azw3`/`kfx`,
/// where `ebook-rs` resolves `<link rel="stylesheet" href="...">` directly from `book.archive()`
/// (bypassing `<head>` `<style>` stripping in Kindle exports and CDATA loss in KFX DOM parsing).
struct AppendLinkedCssTransform {
    css: String,
    all_sections: bool,
}

impl BookTransform for AppendLinkedCssTransform {
    fn name(&self) -> &str {
        "append_linked_css"
    }

    fn transform(&self, book: &mut Book) -> Result<(), EbookError> {
        const CSS_PATH: &str = "bindery_extra_override.css";
        book.archive_mut()
            .insert(CSS_PATH, self.css.as_bytes().to_vec());
        let sections = book.sections_mut();
        let start = if self.all_sections {
            0
        } else {
            sections.len().saturating_sub(1)
        };
        for sec in &mut sections[start..] {
            let dir = sec.full_path.rsplit_once('/').map_or("", |(d, _)| d);
            let depth = dir.split('/').filter(|s| !s.is_empty()).count();
            let href = format!("{}{CSS_PATH}", "../".repeat(depth));
            let link = format!(r#"<link rel="stylesheet" type="text/css" href="{href}"/>"#);
            if let Some(pos) = sec.raw_html.rfind("</head>") {
                sec.raw_html.insert_str(pos, &link);
                sec.processed_html = sec.raw_html.clone();
            }
        }
        Ok(())
    }
}

fn has_kobo_markup(book: &Book) -> bool {
    book.sections().iter().any(|s| {
        s.raw_html.contains("class=\"koboSpan\"")
            || s.raw_html.contains("class='koboSpan'")
            || s.raw_html.contains("id=\"book-columns\"")
            || s.raw_html.contains("id='book-columns'")
    })
}

/// Convert to a sibling temporary file and replace the destination only after
/// the entire book has been encoded and flushed.
pub fn convert(source: &Path, destination: &Path) -> Result<(), String> {
    let (input, output) = validate_conversion_formats(source, destination)?;
    if input != output && matches!(input.as_str(), "epub" | "kepub") {
        metadata::check_epub_content(source)?;
    }
    if input == output && output != "oeb" {
        return write_file_atomic(destination, |out| {
            let mut src = fs::File::open(source).map_err(|e| e.to_string())?;
            io::copy(&mut src, out).map_err(|e| e.to_string())?;
            Ok(())
        });
    }
    let book = open_ebook_rs(source, &input)?;
    if output == "oeb" {
        let bytes = book.export_oeb_bytes().map_err(|e| e.to_string())?;
        return extract_oeb_zip_atomic(&bytes, destination);
    }
    let export_fmt = if output == "kepub" && has_kobo_markup(&book) {
        "epub"
    } else {
        ebook_rs_export_format(output)
    };
    let bytes = book
        .export_format_bytes(export_fmt)
        .map_err(|e| e.to_string())?;
    write_atomic(destination, &bytes)
}

/// Convert any supported input format through `ebook-rs`'s `TransformPipeline` and
/// `ConversionOptions` before encoding the destination format.
pub fn convert_with_options(
    source: &Path,
    destination: &Path,
    opts: &ConvertOptions,
) -> Result<(), String> {
    let (input, output) = validate_conversion_formats(source, destination)?;
    if matches!(input.as_str(), "epub" | "kepub") {
        metadata::check_epub_content(source)?;
    }
    let book = open_ebook_rs(source, &input)?;
    let mut pipeline = TransformPipeline::new();
    if opts.smarten_punctuation {
        pipeline.add(SmartTypographyTransform);
    }
    if opts.remove_paragraph_spacing {
        pipeline.add(StripEmptyParagraphsTransform);
    }
    for (idx, (pattern, replacement)) in opts.search_replace.iter().enumerate() {
        if pattern.is_empty() {
            continue;
        }
        let rust_rep = python_replacement_to_rust(replacement);
        let transform =
            RegexReplaceTransform::new(format!("search_replace_{idx}"), pattern, rust_rep)
                .map_err(|e| e.to_string())?;
        pipeline.add(transform);
    }
    const PARAGRAPH_SPACING_CSS: &str =
        "p { margin-top: 0; margin-bottom: 0; text-indent: 1.5em; }";
    let combined_css = match (opts.remove_paragraph_spacing, opts.extra_css.as_deref()) {
        (true, Some(user)) if !user.trim().is_empty() => {
            Some(format!("{PARAGRAPH_SPACING_CSS}\n{user}"))
        }
        (true, _) => Some(PARAGRAPH_SPACING_CSS.to_owned()),
        (false, Some(user)) if !user.trim().is_empty() => Some(user.to_owned()),
        (false, _) => None,
    };
    let extra_css = if let Some(css) = combined_css.as_deref() {
        match output {
            "epub" | "kepub" | "oeb" | "oebzip" => {
                pipeline.add(EnsureHeadTransform);
                Some(sanitize_extra_css(css))
            }
            "html" | "htmlz" | "zip" => {
                pipeline.add(AppendManifestCssTransform(escape_close_style(css)));
                None
            }
            "mobi" | "azw3" => {
                pipeline.add(EnsureHeadTransform);
                pipeline.add(AppendLinkedCssTransform {
                    css: escape_close_style(css),
                    all_sections: false,
                });
                None
            }
            "kfx" => {
                pipeline.add(EnsureHeadTransform);
                pipeline.add(AppendLinkedCssTransform {
                    css: css.to_owned(),
                    all_sections: true,
                });
                None
            }
            "lit" => {
                pipeline.add(EnsureHeadTransform);
                Some(escape_close_style(css))
            }
            _ => None,
        }
    } else {
        None
    };
    let defaults = ConversionOptions::default();
    let already_kepub = output == "kepub" && has_kobo_markup(&book);
    let conv_opts = ConversionOptions {
        title: opts.title.clone(),
        author: opts.author.clone(),
        cover_image: opts.cover_image.clone(),
        extra_css,
        pdf_page_width: opts.pdf_page_width.unwrap_or(defaults.pdf_page_width),
        pdf_page_height: opts.pdf_page_height.unwrap_or(defaults.pdf_page_height),
        pdf_margin: opts.pdf_margin.unwrap_or(defaults.pdf_margin),
        pdf_font_size: opts.pdf_font_size.unwrap_or(defaults.pdf_font_size),
        optimize_epub: false,
    };
    let export_fmt = if already_kepub {
        "epub"
    } else {
        ebook_rs_export_format(output)
    };
    let bytes = if pipeline.is_empty() {
        book.export_format_bytes_with_options(export_fmt, &conv_opts)
    } else {
        book.export_format_bytes_with_pipeline(export_fmt, &conv_opts, &pipeline)
    }
    .map_err(|e| e.to_string())?;
    if output == "oeb" {
        return extract_oeb_zip_atomic(&bytes, destination);
    }
    write_atomic(destination, &bytes)
}

/// Formats with a native embedded metadata writer. Some device drivers (notably
/// POBI) intentionally pass formats through when stock has no registered writer.
pub const WRITABLE_METADATA: &[&str] = &[
    "azw", "azw3", "azw4", "docm", "docx", "epub", "fb2", "fbz", "htmlz", "kepub", "kfx", "mobi",
    "odt", "oebzip", "pdb", "pdf", "pobi", "prc", "rtf", "txtz",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MetadataTarget {
    Library,
    Device,
}

/// Restrict a full catalogue snapshot to the metadata the target can represent.
pub fn edit_library_metadata(
    path: &Path,
    mut fields: BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
    target: MetadataTarget,
) -> Result<(), String> {
    let ext = format(path)?;
    let for_device = target == MetadataTarget::Device;
    if matches!(
        ext.as_str(),
        "azw" | "azw3" | "azw4" | "mobi" | "prc" | "pobi"
    ) {
        fields.retain(|key, value| {
            if for_device && value.trim().is_empty() {
                return false;
            }
            (for_device && key == "uuid")
                || matches!(
                    key.as_str(),
                    "title"
                        | "authors"
                        | "publisher"
                        | "comments"
                        | "tags"
                        | "pubdate"
                        | "languages"
                        | "identifiers"
                )
        });
        if let Some(ids) = fields.get("identifiers").cloned() {
            let pairs = edit::split_identifier_pairs(&ids)?;
            let filtered: Vec<String> = pairs
                .iter()
                .filter(|(key, val)| {
                    (!val.is_empty() && key == "isbn")
                        || (!for_device && matches!(key.as_str(), "mobi-asin" | "asin" | "amazon"))
                })
                .map(|(key, val)| format!("{key}:{val}"))
                .collect();
            if filtered.is_empty() {
                if for_device {
                    fields.remove("identifiers");
                } else if pairs.is_empty() {
                    fields.insert("identifiers".into(), String::new());
                } else {
                    fields.insert("identifiers".into(), "isbn:".into());
                }
            } else {
                fields.insert("identifiers".into(), filtered.join(","));
            }
        }
        return kindle_metadata::edit(path, &fields, cover, for_device);
    } else if ext == "pdf" {
        fields.retain(|k, _| pdf_metadata::FIELDS.contains(&k.as_str()));
    } else if matches!(ext.as_str(), "fb2" | "fbz") {
        fields.retain(|k, _| fb2_metadata::FIELDS.contains(&k.as_str()));
    } else if ext == "odt" {
        fields.retain(|k, _| odt_metadata::FIELDS.contains(&k.as_str()));
    } else if ext == "rtf" {
        fields.retain(|k, _| rtf_metadata::FIELDS.contains(&k.as_str()));
    } else if ext == "pdb" {
        fields.retain(|k, _| pdb_metadata::FIELDS.contains(&k.as_str()));
    } else if ext == "kfx" {
        fields.retain(|k, v| {
            kfx_metadata::FIELDS.contains(&k.as_str())
                && (!for_device || (!v.trim().is_empty() && k != "identifiers"))
        });
    } else if matches!(ext.as_str(), "docx" | "docm") {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "title" | "authors" | "comments" | "publisher" | "tags" | "languages"
            )
        });
        if for_device {
            return docx_metadata::edit(path, &fields, None);
        }
    } else if matches!(ext.as_str(), "epub" | "kepub" | "htmlz" | "txtz" | "oebzip") {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "title"
                    | "authors"
                    | "publisher"
                    | "comments"
                    | "tags"
                    | "languages"
                    | "identifiers"
                    | "isbn"
                    | "pubdate"
                    | "series"
                    | "series_index"
                    | "rating"
                    | "title_sort"
                    | "author_sort"
                    | "user_metadata"
            )
        });
    }
    edit_metadata(path, &fields, cover)
}

/// Select a record-preserving embedded metadata editor for the original file.
pub fn edit_metadata(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<(), String> {
    match format(path)?.as_str() {
        "epub" | "kepub" | "htmlz" | "txtz" | "oebzip" => edit_epub(path, fields, cover),
        "docx" | "docm" => docx_metadata::edit(path, fields, cover),
        "fb2" | "fbz" => fb2_metadata::edit(path, fields, cover),
        "pdf" => pdf_metadata::edit(path, fields),
        "odt" => odt_metadata::edit(path, fields),
        "rtf" => rtf_metadata::edit(path, fields),
        "pdb" => pdb_metadata::edit(path, fields),
        "kfx" => kfx_metadata::edit(path, fields, cover),
        "mobi" | "prc" | "pobi" | "azw" | "azw3" | "azw4" => {
            kindle_metadata::edit(path, fields, cover, false)
        }
        ext => Err(format!(
            "Embedded metadata editing is unavailable for {ext}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_replacement_handles_escaped_dollar_nul_and_octal() {
        let re = regex::Regex::new("(foo)").unwrap();
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\$1")),
            r"\$1"
        );
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\0")),
            "\0"
        );
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\101")),
            "A"
        );
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\0441")),
            "$1"
        );
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\012")),
            "\n"
        );
        assert_eq!(
            re.replace_all("foo", python_replacement_to_rust(r"\1")),
            "foo"
        );
    }

    #[test]
    fn sanitize_extra_css_prevents_style_and_cdata_breakout() {
        let raw = r#"div > p { content: "a & b"; } </STYLE><script>bad()</script> ]]>"#;
        let sanitized = sanitize_extra_css(raw);
        assert!(!sanitized.to_ascii_lowercase().contains("</style"));
        assert!(sanitized.starts_with("/*<![CDATA[*/"));
        assert!(sanitized.ends_with("/*]]>*/"));
        let xhtml = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><style>{sanitized}</style></head><body><p>ok</p></body></html>"#
        );
        roxmltree::Document::parse(&xhtml).expect("sanitized style must be valid XML");
    }

    #[test]
    fn escape_xml_text_escapes_entities_and_strips_invalid_control_chars() {
        let input = "A & B <tag attr=\"1\" o='2'>\t\n\r\0\x08\x1f\u{fffe}\u{ffff}ok café";
        let escaped = escape_xml_text(input);
        assert_eq!(
            escaped,
            "A &amp; B &lt;tag attr=&quot;1&quot; o=&apos;2&apos;&gt;\t\n\rok café"
        );
        let xml = format!("<root attr=\"{escaped}\">{escaped}</root>");
        let doc = roxmltree::Document::parse(&xml).expect("escaped XML must parse cleanly");
        assert_eq!(
            doc.root_element().text(),
            Some("A & B <tag attr=\"1\" o='2'>\t\n\nok café")
        );
    }

    #[test]
    fn edit_library_metadata_kindle_empty_json_identifiers_clears_mobi_asin() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, "Hello world.\n").unwrap();
        let mobi = dir.path().join("book.mobi");
        convert(&src, &mobi).unwrap();

        edit_library_metadata(
            &mobi,
            BTreeMap::from([(
                "identifiers".into(),
                "isbn:9780140449136,mobi-asin:B00TEST123".into(),
            )]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        let initial = read_metadata(&mobi).unwrap();
        assert_eq!(
            initial.identifiers.get("isbn").map(String::as_str),
            Some("9780140449136")
        );
        assert_eq!(
            initial.identifiers.get("mobi-asin").map(String::as_str),
            Some("B00TEST123")
        );

        edit_library_metadata(
            &mobi,
            BTreeMap::from([("identifiers".into(), "goodreads:12345".into())]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        let partial = read_metadata(&mobi).unwrap();
        assert!(!partial.identifiers.contains_key("isbn"));
        assert_eq!(
            partial.identifiers.get("mobi-asin").map(String::as_str),
            Some("B00TEST123")
        );

        edit_library_metadata(
            &mobi,
            BTreeMap::from([("identifiers".into(), "{}".into())]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        let cleared = read_metadata(&mobi).unwrap();
        assert!(cleared.identifiers.is_empty());
    }
}
