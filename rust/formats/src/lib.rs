//! Native conversion and metadata APIs powered by `ebook-rs`.
#![forbid(unsafe_code)]

pub mod annotations;
pub mod cover;
pub mod huff;
pub mod kfx_metadata;
pub mod languages;
pub mod replacement;

pub use ebook_rs;
/// XML document parser shared by ebook packages and device catalogues.
pub use roxmltree as xml;

use bindery_shared::config;
pub(crate) use bindery_shared::state::destination_parent;
mod docx_metadata;
mod edit;
mod fb2_metadata;
mod kfx_ion;
mod kindle_authors;
mod kindle_metadata;
mod links;
mod metadata;
mod odt_metadata;
mod pdb_metadata;
mod pdf_export;
mod pdf_metadata;
mod rtf_metadata;
mod search_text;

pub use edit::{join_authors, split_authors, split_authors_with_tweak, split_identifier_pairs};
pub use metadata::{
    BookMetadata, epub_has_encrypted_content, normalize_isbn,
    opf_metadata as metadata_from_opf_node, package_path as epub_package_path, parse_xml_dtd,
    read_metadata, read_opf_text, resolve as resolve_package_href,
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
    let mut out = ebook_rs::dom::xml_escape(s);
    out.retain(|c| {
        matches!(c, '\t' | '\n' | '\r') || c >= ' ' && !matches!(c, '\u{fffe}' | '\u{ffff}')
    });
    out
}

/// Recognize EPUB containers without changing the format key stored in the library.
pub fn is_epub(ext: &str) -> bool {
    ["epub", "epub3", "kepub"]
        .iter()
        .any(|name| ext.eq_ignore_ascii_case(name))
}

/// All input formats supported natively by `ebook-rs` (plus zipped FictionBook `fbz`,
/// embedded-PDF `azw4`, and HUFF/CDIC-compressed MOBI).
pub const INPUT_FORMATS: &[&str] = &[
    "adoc", "asciidoc", "azw", "azw3", "azw4", "cbz", "docm", "docx", "epub", "epub3", "fb2",
    "fbz", "htm", "html", "htmlz", "kepub", "kfx", "latex", "lit", "markdown", "md", "mobi", "odt",
    "oeb", "oebzip", "opf", "org", "pdb", "pdf", "pmlz", "pobi", "pptx", "prc", "rb", "rst", "rtf",
    "shtm", "shtml", "tcr", "tex", "text", "txt", "txtz", "typ", "typst", "updb", "xhtm", "xhtml",
    "zip",
];

/// Canonical output names in the UI. OEB and OEBZIP share one exporter.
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

/// Conversion settings shared by the catalogue, devices and desktop app.
#[derive(Clone, Debug, Default)]
pub struct ConvertOptions {
    pub extra_css: Option<String>,
    pub smarten_punctuation: bool,
    pub remove_paragraph_spacing: bool,
    pub remove_paragraph_spacing_indent_size: Option<f32>,
    pub search_replace: Vec<(String, String)>,
    pub pdf_page_width: Option<f32>,
    pub pdf_page_height: Option<f32>,
    pub pdf_margin: Option<f32>,
    pub pdf_margin_left: Option<f32>,
    pub pdf_margin_right: Option<f32>,
    pub pdf_margin_top: Option<f32>,
    pub pdf_margin_bottom: Option<f32>,
    pub pdf_font_size: Option<f32>,
    pub pdf_page_numbers: bool,
    pub pdf_header_template: Option<String>,
    pub pdf_footer_template: Option<String>,
    pub remove_at_page_rules: bool,
    pub remove_widows_and_orphans: bool,
    pub kepub_prefer_justification: bool,
    pub title: Option<String>,
    pub author: Option<String>,
    pub cover_image: Option<(Vec<u8>, String)>,
}

/// Return the exact native page count for PDF (page tree length) and CBZ (comic image count).
/// Returns `None` for other formats or when the file cannot be read.
pub fn pdf_or_cbz_page_count(path: &Path) -> Option<usize> {
    let ext = format(path).ok()?;
    match ext.as_str() {
        "pdf" => {
            let doc = lopdf::Document::load(path).ok()?;
            let count = doc.get_pages().len();
            (count > 0).then_some(count)
        }
        "cbz" => {
            let file = fs::File::open(path).ok()?;
            let mut archive = zip::ZipArchive::new(file).ok()?;
            let mut count = 0usize;
            for i in 0..archive.len() {
                let Ok(entry) = archive.by_index(i) else {
                    continue;
                };
                if entry.is_dir() {
                    continue;
                }
                let Ok(name) = entry.name() else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                let leaf = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
                if lower.starts_with("__macosx/")
                    || lower.starts_with("__macosx\\")
                    || leaf.starts_with("._")
                    || leaf.starts_with('.')
                {
                    continue;
                }
                if let Some((_, ext)) = leaf.rsplit_once('.')
                    && matches!(
                        ext,
                        "jpg"
                            | "jpeg"
                            | "png"
                            | "gif"
                            | "webp"
                            | "bmp"
                            | "tif"
                            | "tiff"
                            | "avif"
                            | "jxl"
                    )
                {
                    count += 1;
                }
            }
            (count > 0).then_some(count)
        }
        _ => None,
    }
}

pub(crate) fn be_u16(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

pub(crate) fn be_u32(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

/// Recognize compound Kobo filenames and the EPUB 3 alias consistently
/// when converting, reading metadata, and editing an exported copy.
pub fn format(path: &Path) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Choose a filename with a book format extension.".to_owned())?;
    if ext.eq_ignore_ascii_case("epub3") {
        return Ok("epub".to_owned());
    }
    if ext.eq_ignore_ascii_case("epub")
        && path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem.to_ascii_lowercase().ends_with(".kepub"))
    {
        return Ok("kepub".to_owned());
    }
    Ok(ext.to_ascii_lowercase())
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
    new_rec0[4..8].copy_from_slice(&(total_unpacked as u32).to_be_bytes());
    if has_flags {
        new_rec0[240..244].copy_from_slice(&0u32.to_be_bytes());
    }
    let mut rebuilt = Vec::with_capacity(raw.len() + total_unpacked);
    rebuilt.extend_from_slice(&raw[..offsets[0]]);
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

fn normalize_oebps(path: &mut str) {
    if (path.len() == 5 || path.as_bytes().get(5) == Some(&b'/'))
        && let Some(prefix) = path.get_mut(..5)
        && prefix.eq_ignore_ascii_case("oebps")
    {
        prefix.make_ascii_uppercase();
    }
}

fn normalize_toc_oebps_case(points: &mut [ebook_rs::nav::NavPoint]) {
    for point in points {
        normalize_oebps(&mut point.full_path);
        normalize_toc_oebps_case(&mut point.subitems);
    }
}

/// Normalize non-uppercase `oebps/` archive keys to `OEBPS/` so `ebook-rs`'s EPUB 3,
/// KEPUB, OEB, OEBZIP, and KFX exporters keep archive, OPF, section, and TOC paths aligned.
fn normalize_archive_oebps_case(book: &mut Book) {
    if book.archive().is_lazy() {
        return;
    }
    let mut changed = false;
    for old in book.archive().list_files() {
        if !old
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("oebps/") && p != "OEBPS/")
        {
            continue;
        }
        let new = format!("OEBPS/{}", &old[6..]);
        if !book.archive().files().contains_key(&new)
            && let Some(bytes) = book.archive_mut().remove(&old)
        {
            book.archive_mut().insert(&new, bytes);
            changed = true;
        }
    }
    if !changed {
        return;
    }
    let opf = book.opf_mut();
    normalize_oebps(&mut opf.opf_path);
    normalize_oebps(&mut opf.opf_dir);
    if let Some(path) = &mut opf.metadata.cover_href {
        normalize_oebps(path);
    }
    for item in opf.manifest.values_mut() {
        normalize_oebps(&mut item.full_path);
    }
    for item in &mut opf.spine {
        normalize_oebps(&mut item.href);
    }
    for item in &mut opf.guide {
        normalize_oebps(&mut item.full_path);
    }
    for sec in book.sections_mut() {
        normalize_oebps(&mut sec.full_path);
    }
    normalize_toc_oebps_case(book.toc_mut());
}

/// Mirror `OEBPS/images/*` entries under `images/*` so non-EPUB exporters (whose
/// FB2/MOBI sections live at the archive root) resolve inline images cleanly.
fn mirror_oebps_images(book: &mut Book) {
    if book.archive().is_lazy() {
        return;
    }
    for src in book.archive().list_files() {
        if let Some(dst) = src.strip_prefix("OEBPS/")
            && dst.starts_with("images/")
            && !book.archive().files().contains_key(dst)
            && let Ok(bytes) = book.archive().read_bytes(&src)
        {
            book.archive_mut().insert(dst, bytes);
        }
    }
}

fn image_ext(fmt: image::ImageFormat) -> Option<&'static str> {
    match fmt {
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::Gif => Some("gif"),
        image::ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

/// Repair `ebook-rs`'s FB2/FBZ cover and inline-image paths.
fn fix_fb2_book(book: &mut Book, decoded_xml: &str) {
    if book.metadata().cover_href.is_none()
        && let Ok(doc) = parse_xml_dtd(decoded_xml)
        && let Some(cover_ref) = doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "coverpage")
            .and_then(|cp| {
                cp.descendants()
                    .find(|n| n.is_element() && n.tag_name().name() == "image")
            })
            .and_then(|img| {
                img.attributes()
                    .find(|a| a.name() == "href")
                    .map(|a| a.value().trim_start_matches('#').to_owned())
            })
            .filter(|id| !id.is_empty())
    {
        let candidates = [
            format!("OEBPS/images/{cover_ref}"),
            format!("images/{cover_ref}"),
        ];
        let matched = candidates
            .iter()
            .find(|p| book.archive().contains(p))
            .cloned()
            .or_else(|| {
                let prefix = format!("OEBPS/images/{cover_ref}.");
                book.archive()
                    .list_files()
                    .into_iter()
                    .find(|p| p.starts_with(&prefix))
            });
        if let Some(path) = matched {
            book.opf_mut().metadata.cover_href = Some(path);
        }
    }
}

/// Repair `ebook-rs`'s MOBI/AZW3 cover, inline-image, CP1252 EXTH, and co-author handling.
fn fix_mobi_book(book: &mut Book, path: &Path) {
    let Ok(meta) = kindle_metadata::read(path) else {
        return;
    };
    let opf_meta = &mut book.opf_mut().metadata;
    if !meta.title.trim().is_empty() {
        opf_meta.title = meta.title;
    }
    if !meta.authors.is_empty() {
        opf_meta.creators = meta.authors;
    }
    if let Some(publisher) = meta.publisher.filter(|s| !s.trim().is_empty()) {
        opf_meta.publishers = vec![publisher];
    }
    if let Some(desc) = meta.comments.filter(|s| !s.trim().is_empty()) {
        opf_meta.description = Some(desc);
    }
    if !meta.tags.is_empty() {
        opf_meta.subjects = meta.tags;
    }
    if !meta.languages.is_empty() {
        opf_meta.languages = meta.languages;
    }
    if let Some(pubdate) = meta.pubdate.filter(|s| !s.trim().is_empty()) {
        opf_meta.pub_date = Some(pubdate);
    }
    if opf_meta.cover_href.is_none()
        && let Some(cover_bytes) = meta.cover
    {
        let ext = image::guess_format(&cover_bytes)
            .ok()
            .and_then(image_ext)
            .unwrap_or("jpg");
        let cover_path = format!("OEBPS/images/bindery_mobi_cover.{ext}");
        book.archive_mut().insert(&cover_path, cover_bytes);
        book.opf_mut().metadata.cover_href = Some(cover_path);
    }
}

fn normalize_xml_decl_utf8(xml: &str) -> String {
    let trimmed = xml.trim_start();
    let ws_len = xml.len() - trimmed.len();
    if trimmed.starts_with("<?xml")
        && let Some(end) = trimmed.find("?>")
    {
        static ENC_ATTR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r#"(?i)\bencoding\s*=\s*["'][^"']*["']"#).unwrap()
        });
        let decl = &trimmed[..end + 2];
        let fixed_decl = ENC_ATTR.replace(decl, "encoding=\"UTF-8\"");
        let mut out = String::with_capacity(xml.len() + 8);
        out.push_str(&xml[..ws_len]);
        out.push_str(&fixed_decl);
        out.push_str(&trimmed[end + 2..]);
        return out;
    }
    xml.to_owned()
}

/// Open a standalone `.opf` package safely without recursively slurping unrelated
/// files from the parent directory or following symlinks.
fn open_opf_safe(path: &Path) -> Result<Book, String> {
    const MAX_OPF_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
    let opf_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    if opf_meta.file_type().is_symlink() || !opf_meta.is_file() {
        return Err("Refusing to open symlink or non-file OPF package".into());
    }
    if opf_meta.len() > 16 * 1024 * 1024 {
        return Err("OPF package exceeds size limit".into());
    }
    let opf_bytes =
        fs::read(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let (opf_text, enc) = metadata::decode_xml(&opf_bytes, "package.opf")?;
    let parent = destination_parent(path);
    let canon_root = parent
        .canonicalize()
        .map_err(|e| format!("Could not resolve OPF directory: {e}"))?;
    let opf_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid OPF filename")?;

    let manifest_paths = {
        let doc = parse_xml_dtd(&opf_text).map_err(|e| format!("Invalid OPF package: {e}"))?;
        doc.root_element()
            .children()
            .filter(|n| n.has_tag_name("manifest"))
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name("item"))
            .filter_map(|item| metadata::resolve(opf_name, item.attribute("href")?.trim()))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let utf8_opf = if enc.name() == "UTF-8" {
        opf_text.into_bytes()
    } else {
        normalize_xml_decl_utf8(&opf_text).into_bytes()
    };
    let mut archive = ebook_rs::EpubArchive::empty();
    let mut total_bytes = utf8_opf.len() as u64;
    archive.insert(opf_name, utf8_opf);
    for rel_str in manifest_paths {
        // resolve() rejects absolute paths and traversal. Also reject links in any component.
        let mut candidate = canon_root.clone();
        let mut size = None;
        for seg in rel_str.split('/') {
            candidate.push(seg);
            let Ok(meta) = fs::symlink_metadata(&candidate) else {
                size = None;
                break;
            };
            size = meta.is_file().then_some(meta.len());
            if meta.is_symlink() {
                break;
            }
        }
        let Some(size) = size else { continue };
        total_bytes = total_bytes
            .checked_add(size)
            .filter(|&n| n <= MAX_OPF_TOTAL_BYTES)
            .ok_or("OPF package assets exceed size limit")?;
        if let Ok(bytes) = fs::read(&candidate) {
            archive.insert(&rel_str, bytes);
        }
    }

    let container_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n  \
         <rootfiles>\n    \
         <rootfile full-path=\"{}\" media-type=\"application/oebps-package+xml\"/>\n  \
         </rootfiles>\n\
         </container>\n",
        escape_xml_text(opf_name)
    );
    archive.insert("META-INF/container.xml", container_xml.into_bytes());
    Book::from_archive_with_passphrase(archive, None)
        .map_err(|e| format!("Could not open {}: {e}", path.display()))
}

// ebook-rs 0.23.1 calculates title and SVG offsets on lowercased HTML, then
// slices the original. Protect only exporters that render through Book::section.
fn protect_render_offsets(book: &mut Book) {
    fn changes_width(c: char) -> bool {
        !c.is_ascii() && c.to_lowercase().map(char::len_utf8).sum::<usize>() != c.len_utf8()
    }
    for sec in book.sections_mut() {
        if !sec.raw_html.chars().any(changes_width) {
            continue;
        }
        let lower = sec.raw_html.to_ascii_lowercase();
        if !lower.contains("<title") && !lower.contains("<image") {
            continue;
        }
        for html in [&mut sec.raw_html, &mut sec.processed_html] {
            let mut safe = String::with_capacity(html.len());
            for c in html.chars() {
                if changes_width(c) {
                    use std::fmt::Write as _;
                    let _ = write!(safe, "&#x{:X};", c as u32);
                } else {
                    safe.push(c);
                }
            }
            *html = safe;
        }
    }
}

// parse_tex escapes inline commands and verbatim blocks but leaves ordinary
// text unescaped. Keep its generated markup and escape literal comparisons.
fn escape_tex_prose(book: &mut Book) {
    static PART: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"<div class="tex-content">|</div>|</?(?:h[1-3]|p|ul|li|strong|em|pre|code)>|&(?:amp|lt|gt|quot|apos);|[<&>]"#).unwrap()
    });
    for sec in book.sections_mut() {
        let html = PART.replace_all(&sec.raw_html, |c: &regex::Captures<'_>| match &c[0] {
            "<" => "&lt;".to_owned(),
            ">" => "&gt;".to_owned(),
            "&" => "&amp;".to_owned(),
            markup => markup.to_owned(),
        });
        sec.raw_html = html.into_owned();
        sec.processed_html.clone_from(&sec.raw_html);
        sec.plain_text = ebook_rs::section::extract_plain_text(&sec.raw_html);
        sec.plain_text_lower = sec.plain_text.to_lowercase();
        sec.char_count = sec.plain_text.chars().count();
    }
}

fn find_doctype_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_subset = false;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' {
            in_subset = true;
        } else if b == b']' {
            in_subset = false;
        } else if b == b'>' && !in_subset {
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Guard against `ebook-rs` `export_fb2_bytes` byte-4 char-boundary panic on non-ASCII `pub_date`,
/// `UniversalEpub3Exporter::ensure_xhtml_preamble` byte-9 char-boundary panic, and non-EPUB
/// inline-image path resolution.
fn sanitize_for_export(book: &mut Book, output: &str) {
    if matches!(output, "html" | "htmlz" | "zip" | "md") {
        links::flatten(book, output == "md");
    }
    if !matches!(output, "epub" | "kepub" | "oeb" | "oebzip" | "pdf") {
        mirror_oebps_images(book);
        protect_render_offsets(book);
    }
    if output == "fb2"
        && let Some(raw_date) = book.opf_mut().metadata.pub_date.clone()
    {
        let trimmed = raw_date.trim();
        if trimmed.len() >= 4 && !trimmed.is_char_boundary(4) {
            let year = trimmed
                .as_bytes()
                .windows(4)
                .find(|w| w.iter().all(u8::is_ascii_digit))
                .and_then(|w| std::str::from_utf8(w).ok())
                .map(str::to_owned);
            book.opf_mut().metadata.pub_date = year;
        }
    }
    if matches!(output, "epub" | "kepub" | "oeb" | "oebzip") {
        for sec in book.sections_mut() {
            let trimmed = sec.raw_html.trim_start();
            let after_xml = if trimmed.starts_with("<?xml") {
                trimmed
                    .find("?>")
                    .map_or(trimmed, |end| trimmed[end + 2..].trim_start())
            } else {
                trimmed
            };
            if after_xml.len() >= 9 && !after_xml.is_char_boundary(9) {
                // Only inspect a real leading DOCTYPE after whitespace/comments — never
                // rewrite `<!doctype` appearing inside comments or chapter prose.
                let mut pos = 0usize;
                loop {
                    let rest = &after_xml[pos..];
                    let ws = rest.len() - rest.trim_start().len();
                    pos += ws;
                    if let Some(after_open) = after_xml[pos..].strip_prefix("<!--")
                        && let Some(end_comment) = after_open.find("-->")
                    {
                        pos += 4 + end_comment + 3;
                        continue;
                    }
                    break;
                }
                let leading_dt = after_xml[pos..]
                    .get(..9)
                    .is_some_and(|head| head.eq_ignore_ascii_case("<!doctype"))
                    .then(|| find_doctype_end(&after_xml[pos..]))
                    .flatten();
                if let Some(dt_rel_end) = leading_dt {
                    let dt_end = pos + dt_rel_end;
                    let doctype = &after_xml[pos..dt_end];
                    let before = &after_xml[..pos];
                    let rest = &after_xml[dt_end..];
                    sec.raw_html = format!("{doctype}\n{before}{rest}");
                } else {
                    sec.raw_html = format!("<!DOCTYPE html>\n{after_xml}");
                }
                sec.processed_html = sec.raw_html.clone();
            }
        }
    }
}

/// Link `ebook-rs`'s orphan EPUB 3 `<meta property="group-position">` to its
/// `<meta property="belongs-to-collection">` via `id` / `refines` so `series_index`
/// survives EPUB/KEPUB/OEB/OEBZIP export.
fn patch_series(opf: &str) -> Option<String> {
    const COLLECTION: &str = r#"<meta property="belongs-to-collection">"#;
    const POSITION: &str = r#"<meta property="group-position">"#;
    let (before, rest) = opf.split_once(COLLECTION)?;
    let (name, rest) = rest.split_once("</meta>")?;
    let id = (1usize..).map(|n| format!("collection-{n}")).find(|id| {
        !opf.contains(&format!("id=\"{id}\"")) && !opf.contains(&format!("id='{id}'"))
    })?;
    let rest = rest.replacen(
        POSITION,
        &format!(r##"<meta refines="#{id}" property="group-position">"##),
        1,
    );
    Some(format!(
        r##"{before}<meta property="belongs-to-collection" id="{id}">{name}</meta><meta refines="#{id}" property="collection-type">series</meta>{rest}"##
    ))
}

// KEPUB instrumentation XML-escapes already escaped text and attributes.
// Undo exactly one layer in the generated body, leaving the head alone.
fn patch_kobo_body(xhtml: &str) -> Option<String> {
    const OPEN: &str = r#"<div id="book-columns"><div id="book-inner">"#;
    static DOUBLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"&amp;([a-zA-Z][a-zA-Z0-9]*|#[0-9]+|#[xX][0-9a-fA-F]+);").unwrap()
    });
    let (head, rest) = xhtml.split_once(OPEN)?;
    let (inner, tail) = rest.rsplit_once("</div></div>")?;
    let std::borrow::Cow::Owned(body) = DOUBLE.replace_all(inner, |caps: &regex::Captures<'_>| {
        let entity = format!("&{};", &caps[1]);
        escape_xml_text(&ebook_rs::decode_html_entities(&entity))
    }) else {
        return None;
    };
    Some(format!("{head}{OPEN}{body}</div></div>{tail}"))
}

fn is_kepub_instrumented_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (lower.ends_with(".xhtml") || lower.ends_with(".html"))
        && !lower.ends_with("nav.xhtml")
        && !lower.ends_with("toc.xhtml")
}

fn patch_epub_export(bytes: Vec<u8>, instrumented: bool) -> zip::result::ZipResult<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(io::Cursor::new(&bytes))?;
    let package = if archive.index_for_name("OEBPS/content.opf").is_some() {
        "OEBPS/content.opf"
    } else {
        "content.opf"
    };
    let mut opf = String::new();
    archive.by_name(package)?.read_to_string(&mut opf)?;
    let mut series = patch_series(&opf);
    if series.is_none() && !instrumented {
        return Ok(bytes);
    }
    let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::with_capacity(bytes.len())));
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        if name == package {
            if let Some(text) = series.take() {
                writer.start_file(name, entry.options())?;
                writer.write_all(text.as_bytes())?;
            } else {
                writer.raw_copy_file(entry)?;
            }
        } else if instrumented && is_kepub_instrumented_entry(&name) {
            let options = entry.options();
            let mut raw = Vec::new();
            entry.read_to_end(&mut raw)?;
            let out = std::str::from_utf8(&raw)
                .ok()
                .and_then(patch_kobo_body)
                .map_or(raw, String::into_bytes);
            writer.start_file(name, options)?;
            writer.write_all(&out)?;
        } else {
            writer.raw_copy_file(entry)?;
        }
    }
    Ok(writer.finish()?.into_inner())
}

/// Rewrite references to `old_base` inside HTML/CSS asset attributes (`src=`, `href=`,
/// `xlink:href=`, `url(...)`) only at path/attribute delimiter boundaries, leaving prose untouched.
fn replace_html_asset_ref(html: &str, old_base: &str, new_base: &str) -> String {
    let escaped = regex::escape(old_base);
    let Ok(re) = regex::Regex::new(&format!(
        r#"(?i)((?:[\s:](?:src|href)\s*=\s*"(?:[^"?#]*/)?)|(?:[\s:](?:src|href)\s*=\s*'(?:[^'?#]*/)?)|(?:\burl\(\s*["']?(?:[^"')?#]*/)?)){escaped}(["')?#])"#
    )) else {
        return html.to_owned();
    };
    re.replace_all(html, |caps: &regex::Captures<'_>| {
        let prefix = &caps[1];
        let suffix = &caps[2];
        let trimmed = prefix.trim_start();
        let valid_close = if trimmed.to_ascii_lowercase().starts_with("url(") {
            true
        } else if prefix.contains('"') {
            matches!(suffix, "\"" | "?" | "#")
        } else {
            matches!(suffix, "'" | "?" | "#")
        };
        if valid_close {
            format!("{prefix}{new_base}{suffix}")
        } else {
            caps[0].to_owned()
        }
    })
    .into_owned()
}

/// When a book's cover entry has bytes whose format disagrees with its filename
/// extension (e.g. JPEG bytes stored in `cover1.png` after an in-place OPF edit),
/// align the in-memory archive path with the true extension so `ebook-rs`'s
/// extension-based MIME detection labels the exported cover accurately.
fn align_cover_extension_for_export(book: &mut Book) {
    if book.archive().is_lazy() {
        return;
    }
    let Some(old_path) = book.metadata().cover_href.clone() else {
        return;
    };
    let Ok(bytes) = book.archive().read_bytes_ref(&old_path) else {
        return;
    };
    let Ok(fmt) = image::guess_format(bytes) else {
        return;
    };
    let Some(want_ext) = image_ext(fmt) else {
        return;
    };
    let (dir, old_base) = match old_path.rsplit_once('/') {
        Some((d, b)) => (Some(d), b),
        None => (None, old_path.as_str()),
    };
    let cur_ext = old_base
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let matches =
        (want_ext == "jpg" && matches!(cur_ext.as_str(), "jpg" | "jpeg")) || cur_ext == want_ext;
    if matches {
        return;
    }
    let stem = old_base.rsplit_once('.').map_or(old_base, |(s, _)| s);
    let new_base = format!("{stem}.{want_ext}");
    let new_path = match dir {
        Some(d) => format!("{d}/{new_base}"),
        None => new_base.clone(),
    };
    if book.archive().contains(&new_path) {
        return;
    }
    let Some(removed) = book.archive_mut().remove(&old_path) else {
        return;
    };
    book.archive_mut().insert(&new_path, removed);
    let new_mime = fmt.to_mime_type().to_owned();
    let opf = book.opf_mut();
    opf.metadata.cover_href = Some(new_path.clone());
    for item in opf.manifest.values_mut() {
        if item.full_path == old_path {
            item.full_path = new_path.clone();
            if let Some((prefix, _)) = item.href.rsplit_once('/') {
                item.href = format!("{prefix}/{new_base}");
            } else {
                item.href = new_base.clone();
            }
            item.media_type = new_mime.clone();
        }
    }
    for sec in book.sections_mut() {
        if sec.raw_html.contains(old_base) {
            sec.raw_html = replace_html_asset_ref(&sec.raw_html, old_base, &new_base);
            sec.processed_html = replace_html_asset_ref(&sec.processed_html, old_base, &new_base);
        }
    }
}

pub(crate) fn open_ebook_rs(path: &Path, ext: &str) -> Result<Book, String> {
    match ext {
        "epub" | "kepub" => metadata::check_epub_content(path)?,
        "kfx" => kfx_metadata::check_kfx_content(path)?,
        _ => {}
    }
    let open_err = |e: EbookError| format!("Could not open {}: {e}", path.display());
    let read_bytes =
        || fs::read(path).map_err(|e| format!("Could not open {}: {e}", path.display()));
    let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("eBook");
    let book = match ext {
        "fbz" | "fb2" => {
            let bytes = if ext == "fbz" {
                let file = fs::File::open(path)
                    .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
                let mut archive = zip::ZipArchive::new(file)
                    .map_err(|e| format!("Invalid FBZ archive {}: {e}", path.display()))?;
                let name = fb2_metadata::find_fbz_entry(&mut archive, true)?
                    .ok_or_else(|| format!("No .fb2 entry found in {}", path.display()))?;
                metadata::entry(&mut archive, &name, 64 * 1024 * 1024)?
            } else {
                read_bytes()?
            };
            let decoded = decode_xml_text(&bytes, "FictionBook")?;
            let mut parsed = Fb2Book::parse(decoded.as_bytes()).map_err(open_err)?;
            fix_fb2_book(&mut parsed, &decoded);
            parsed
        }
        "cbz" => CbzBook::parse(&read_bytes()?, title).map_err(open_err)?,
        "md" | "markdown" | "txt" | "text" => {
            let decoded = ebook_rs::decode_bytes_with_encoding(&read_bytes()?, None)
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            TxtBook::parse(decoded.as_bytes(), title, matches!(ext, "md" | "markdown"))
                .map_err(open_err)?
        }
        "htm" | "html" | "shtm" | "shtml" | "xhtm" | "xhtml" => {
            let decoded = decode_html_bytes(&read_bytes()?);
            ebook_rs::formats::parse_html(decoded.as_bytes(), title).map_err(open_err)?
        }
        "opf" => open_opf_safe(path)?,
        "tex" | "latex" => {
            let mut parsed = Book::from_file(path).map_err(open_err)?;
            escape_tex_prose(&mut parsed);
            parsed
        }
        "azw4" => open_azw4(path)?,
        "mobi" | "azw" | "azw3" | "prc" | "pobi" => {
            let mut parsed = if let Some(book) = try_open_huff_mobi(path)? {
                book
            } else {
                Book::from_file(path).map_err(open_err)?
            };
            fix_mobi_book(&mut parsed, path);
            parsed
        }
        _ => Book::from_file(path).map_err(open_err)?,
    };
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
        let Some(j) = ebook_rs::section::find_tag_end(s, i + 1) else {
            break;
        };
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

fn strip_at_page_rules(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    let mut last = 0usize;
    while i < bytes.len() {
        if let Some(end) = skip_css_token(bytes, i) {
            i = end;
            continue;
        }
        if bytes[i] == b'@'
            && bytes
                .get(i + 1..i + 5)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"page"))
            && bytes
                .get(i + 5)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'-' && *b != b'_')
        {
            out.push_str(&css[last..i]);
            let mut j = i + 5;
            let mut depth = 0usize;
            while j < bytes.len() {
                if let Some(end) = skip_css_token(bytes, j) {
                    j = end;
                    continue;
                }
                if bytes[j] == b'{' {
                    depth += 1;
                    j += 1;
                } else if bytes[j] == b'}' {
                    if depth > 0 {
                        depth -= 1;
                        j += 1;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        // Enclosing block ended before @page opened a block or hit `;`;
                        // stop without consuming the enclosing `}`.
                        break;
                    }
                } else if bytes[j] == b';' && depth == 0 {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            i = j;
            last = j;
            continue;
        }
        i += 1;
    }
    out.push_str(&css[last..]);
    out
}

// Neither braces nor semicolons inside these tokens delimit CSS rules.
fn skip_css_token(bytes: &[u8], i: usize) -> Option<usize> {
    match bytes[i] {
        b'/' if bytes.get(i + 1) == Some(&b'*') => Some(skip_css_comment(bytes, i)),
        b'"' | b'\'' => Some(skip_css_string(bytes, i)),
        b'\\' => Some(skip_css_escape(bytes, i)),
        b'u' | b'U' if is_css_url_start(bytes, i) => Some(skip_css_url(bytes, i)),
        _ => None,
    }
}

fn skip_css_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
        i += 1;
    }
    (i + 2).min(bytes.len())
}

fn skip_css_escape(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if i >= bytes.len() {
        return bytes.len();
    }
    if bytes[i].is_ascii_hexdigit() {
        let end = (i + 6).min(bytes.len());
        while i < end && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        if i < bytes.len() {
            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else if matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                i += 1;
            }
        }
        return i;
    }
    if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
        return i + 2;
    }
    i += 1;
    while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
        i += 1;
    }
    i
}

fn is_css_url_start(bytes: &[u8], i: usize) -> bool {
    bytes
        .get(i..i + 4)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"url("))
        && (i == 0
            || (!bytes[i - 1].is_ascii_alphanumeric()
                && bytes[i - 1] != b'-'
                && bytes[i - 1] != b'_'
                && bytes[i - 1] < 0x80))
}

fn skip_css_url(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 4;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
        i = skip_css_string(bytes, i);
        while i < bytes.len() {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                i = skip_css_comment(bytes, i);
            } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                i = skip_css_string(bytes, i);
            } else if bytes[i] == b'\\' {
                i = skip_css_escape(bytes, i);
            } else if bytes[i] == b')' {
                return i + 1;
            } else {
                i += 1;
            }
        }
        return bytes.len();
    }
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = skip_css_escape(bytes, i);
        } else if bytes[i] == b')' {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn skip_css_string(bytes: &[u8], start: usize) -> usize {
    let q = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = skip_css_escape(bytes, i);
        } else if bytes[i] == q {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn strip_widows_and_orphans(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0usize;
    let mut last = 0usize;
    let mut at_boundary = true;

    while i < bytes.len() {
        if let Some(end) = skip_css_token(bytes, i) {
            at_boundary = bytes[i] == b'/';
            i = end;
            continue;
        }
        if at_boundary {
            let kw_len = if bytes
                .get(i..i + 6)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"widows"))
            {
                Some(6)
            } else if bytes
                .get(i..i + 7)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"orphans"))
            {
                Some(7)
            } else {
                None
            };
            if let Some(len) = kw_len {
                let mut j = i + len;
                let valid_kw_end = bytes
                    .get(j)
                    .is_none_or(|b| b.is_ascii_whitespace() || *b == b':' || *b == b'/');
                if valid_kw_end {
                    while j < bytes.len() {
                        if bytes[j].is_ascii_whitespace() {
                            j += 1;
                        } else if j + 1 < bytes.len() && bytes[j] == b'/' && bytes[j + 1] == b'*' {
                            j = skip_css_comment(bytes, j);
                        } else {
                            break;
                        }
                    }
                    if bytes.get(j) == Some(&b':') {
                        j += 1;
                        let mut is_selector = false;
                        let mut has_value_or_term = false;
                        while j < bytes.len() {
                            if let Some(end) = skip_css_token(bytes, j) {
                                has_value_or_term |= bytes[j] != b'/';
                                j = end;
                                continue;
                            }
                            match bytes[j] {
                                b';' => {
                                    has_value_or_term = true;
                                    j += 1;
                                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                                        j += 1;
                                    }
                                    break;
                                }
                                b'}' => {
                                    has_value_or_term = true;
                                    break;
                                }
                                b'{' => {
                                    is_selector = true;
                                    break;
                                }
                                b => {
                                    if !b.is_ascii_whitespace() {
                                        has_value_or_term = true;
                                    }
                                    j += 1;
                                }
                            }
                        }
                        if !is_selector && has_value_or_term {
                            out.push_str(&css[last..i]);
                            i = j;
                            last = j;
                            at_boundary = true;
                            continue;
                        }
                    }
                }
            }
        }
        at_boundary = matches!(bytes[i], b';' | b'{' | b'}') || bytes[i].is_ascii_whitespace();
        i += 1;
    }
    out.push_str(&css[last..]);
    out
}

fn decode_utf16_at_charset(raw: &[u8]) -> Option<String> {
    const PREFIX: &[u8] = b"@charset";
    let head = raw.get(..PREFIX.len() * 2)?;
    let matches = |byte: usize| {
        head.as_chunks::<2>()
            .0
            .iter()
            .zip(PREFIX)
            .all(|(pair, expected)| {
                pair[byte].eq_ignore_ascii_case(expected) && pair[1 - byte] == 0
            })
    };
    let enc = if matches(0) {
        encoding_rs::UTF_16LE
    } else if matches(1) {
        encoding_rs::UTF_16BE
    } else {
        return None;
    };
    Some(
        enc.decode_without_bom_handling(&raw[..raw.len() & !1])
            .0
            .into_owned(),
    )
}

fn find_leading_css_charset(bytes: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut i = 0usize;
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        i = 3;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    if !bytes
        .get(i..i + 8)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"@charset"))
    {
        return None;
    }
    i += 8;
    let ws_start = i;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i == ws_start || i >= bytes.len() {
        return None;
    }
    let q = bytes[i];
    if q != b'"' && q != b'\'' {
        return None;
    }
    i += 1;
    let label_start = i;
    while i < bytes.len() && bytes[i] != q && bytes[i] != b'\n' && bytes[i] != b'\r' {
        i += 1;
    }
    if bytes.get(i) != Some(&q) {
        return None;
    }
    let label = &bytes[label_start..i];
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b';') {
        return None;
    }
    Some((start, i + 1, label))
}

fn decode_css_bytes(raw: &[u8]) -> String {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(raw) {
        return enc
            .decode_without_bom_handling(&raw[bom_len..])
            .0
            .into_owned();
    }
    if let Some(decoded) = decode_utf16_at_charset(raw) {
        return decoded;
    }
    if let Some((_, _, label)) = find_leading_css_charset(raw)
        && let Some(enc) = encoding_rs::Encoding::for_label(label)
    {
        // Per CSS Syntax Level 3 §3.2, an ASCII-readable @charset naming UTF-16 is UTF-8.
        let effective = if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
            encoding_rs::UTF_8
        } else {
            enc
        };
        return effective.decode_without_bom_handling(raw).0.into_owned();
    }
    ebook_rs::decode_bytes_with_encoding(raw, None)
}

fn rewrite_css_charset_to_utf8(css: &str) -> String {
    let stripped = css.strip_prefix('\u{FEFF}').unwrap_or(css);
    if let Some((start, end, label)) = find_leading_css_charset(stripped.as_bytes())
        && encoding_rs::Encoding::for_label(label) != Some(encoding_rs::UTF_8)
    {
        let mut out = String::with_capacity(stripped.len() + 16);
        out.push_str(&stripped[..start]);
        out.push_str(r#"@charset "UTF-8";"#);
        out.push_str(&stripped[end..]);
        return out;
    }
    stripped.to_owned()
}

fn clean_css(css: &str, remove_at_page: bool, remove_widows_and_orphans: bool) -> String {
    let mut s = if remove_at_page {
        strip_at_page_rules(css)
    } else {
        css.to_owned()
    };
    if remove_widows_and_orphans {
        s = strip_widows_and_orphans(&s);
    }
    s
}

/// Strip `@page { ... }` rules and/or `widows:` / `orphans:` CSS declarations from
/// archive stylesheets, `<style>` tags, and inline `style` attributes.
struct CssCleanupTransform {
    remove_at_page: bool,
    remove_widows_and_orphans: bool,
}

impl BookTransform for CssCleanupTransform {
    fn name(&self) -> &str {
        "css_cleanup"
    }

    fn transform(&self, book: &mut Book) -> Result<(), EbookError> {
        static STYLE_BLOCK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?is)(<style\b[^>]*>)(.*?)(</style\s*>)").unwrap()
        });
        static INLINE_STYLE_DQ: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r#"(?i)(\bstyle\s*=\s*")([^"]*)(")"#).unwrap()
            });
        static INLINE_STYLE_SQ: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r"(?i)(\bstyle\s*=\s*')([^']*)(')").unwrap()
            });

        if !book.archive().is_lazy() {
            for path in book
                .archive()
                .list_files()
                .into_iter()
                .filter(|p| p.to_ascii_lowercase().ends_with(".css"))
            {
                let Ok(bytes) = book.archive().read_bytes_ref(&path) else {
                    continue;
                };
                let decoded = decode_css_bytes(bytes);
                let cleaned = clean_css(
                    &decoded,
                    self.remove_at_page,
                    self.remove_widows_and_orphans,
                );
                if cleaned != decoded {
                    let out = rewrite_css_charset_to_utf8(&cleaned);
                    book.archive_mut().insert(&path, out.into_bytes());
                }
            }
        }
        for sec in book.sections_mut() {
            let mut updated = STYLE_BLOCK
                .replace_all(&sec.raw_html, |caps: &regex::Captures<'_>| {
                    let cleaned = clean_css(
                        &caps[2],
                        self.remove_at_page,
                        self.remove_widows_and_orphans,
                    );
                    format!("{}{cleaned}{}", &caps[1], &caps[3])
                })
                .into_owned();
            if self.remove_widows_and_orphans {
                for pattern in [&*INLINE_STYLE_DQ, &*INLINE_STYLE_SQ] {
                    if let std::borrow::Cow::Owned(cleaned) =
                        pattern.replace_all(&updated, |caps: &regex::Captures<'_>| {
                            format!(
                                "{}{}{}",
                                &caps[1],
                                strip_widows_and_orphans(&caps[2]),
                                &caps[3]
                            )
                        })
                    {
                        updated = cleaned;
                    }
                }
            }
            if updated != sec.raw_html {
                sec.raw_html = updated.clone();
                sec.processed_html = updated;
            }
        }
        Ok(())
    }
}

/// Convert to a sibling temporary file and replace the destination only after
/// the entire book has been encoded and flushed.
pub fn convert(source: &Path, destination: &Path) -> Result<(), String> {
    let (input, output) = validate_conversion_formats(source, destination)?;
    if input == output && output != "oeb" {
        return write_file_atomic(destination, |out| {
            let mut src = fs::File::open(source).map_err(|e| e.to_string())?;
            io::copy(&mut src, out).map_err(|e| e.to_string())?;
            Ok(())
        });
    }
    convert_with_options(source, destination, &ConvertOptions::default())
}

/// Convert any supported input format through `ebook-rs`'s `TransformPipeline` and
/// `ConversionOptions` before encoding the destination format.
pub fn convert_with_options(
    source: &Path,
    destination: &Path,
    opts: &ConvertOptions,
) -> Result<(), String> {
    let (input, output) = validate_conversion_formats(source, destination)?;
    let mut book = open_ebook_rs(source, &input)?;
    normalize_archive_oebps_case(&mut book);
    align_cover_extension_for_export(&mut book);
    let mut pipeline = TransformPipeline::new();
    if opts.remove_at_page_rules || opts.remove_widows_and_orphans {
        pipeline.add(CssCleanupTransform {
            remove_at_page: opts.remove_at_page_rules,
            remove_widows_and_orphans: opts.remove_widows_and_orphans,
        });
    }
    if opts.remove_paragraph_spacing {
        pipeline.add(StripEmptyParagraphsTransform);
    }
    for (idx, (pattern, replacement)) in opts.search_replace.iter().enumerate() {
        if pattern.is_empty() {
            continue;
        }
        // Match Calibre's default MULTILINE flag; an explicit `(?-m)` in `pattern` still overrides it.
        let multiline_pat = format!("(?m){pattern}");
        let rust_rep = replacement::for_conversion(&multiline_pat, replacement)?;
        let transform =
            RegexReplaceTransform::new(format!("search_replace_{idx}"), &multiline_pat, rust_rep)
                .map_err(|e| e.to_string())?;
        pipeline.add(transform);
    }
    if opts.smarten_punctuation {
        pipeline.add(SmartTypographyTransform);
    }
    const KEPUB_JUSTIFY_CSS: &str = "body { text-align: justify; }";
    let paragraph_spacing_css = opts.remove_paragraph_spacing.then(|| {
        let indent = opts
            .remove_paragraph_spacing_indent_size
            .filter(|v| v.is_finite())
            .unwrap_or(1.5);
        if indent < 0.0 {
            "p { margin-top: 0; margin-bottom: 0; }".to_owned()
        } else {
            format!("p {{ margin-top: 0; margin-bottom: 0; text-indent: {indent}em; }}")
        }
    });
    let mut css_parts: Vec<&str> = Vec::new();
    if let Some(css) = paragraph_spacing_css.as_deref() {
        css_parts.push(css);
    }
    if output == "kepub" && opts.kepub_prefer_justification {
        css_parts.push(KEPUB_JUSTIFY_CSS);
    }
    if let Some(user) = opts
        .extra_css
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        css_parts.push(user);
    }
    let combined_css = (!css_parts.is_empty()).then(|| css_parts.join("\n"));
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
            "mobi" | "azw3" | "kfx" => {
                pipeline.add(EnsureHeadTransform);
                let kfx = output == "kfx";
                pipeline.add(AppendLinkedCssTransform {
                    css: if kfx {
                        css.to_owned()
                    } else {
                        escape_close_style(css)
                    },
                    all_sections: kfx,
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
    const DEFAULT_PDF_MARGIN_PT: f32 = 72.0;
    const DEFAULT_PDF_FONT_SIZE_PT: f32 = 15.0;
    let defaults = ConversionOptions::default();
    let conv_opts = ConversionOptions {
        title: opts.title.clone(),
        author: opts.author.clone(),
        cover_image: opts.cover_image.clone(),
        extra_css,
        pdf_page_width: opts.pdf_page_width.unwrap_or(defaults.pdf_page_width),
        pdf_page_height: opts.pdf_page_height.unwrap_or(defaults.pdf_page_height),
        pdf_margin: opts.pdf_margin.unwrap_or(DEFAULT_PDF_MARGIN_PT),
        pdf_font_size: opts.pdf_font_size.unwrap_or(DEFAULT_PDF_FONT_SIZE_PT),
        optimize_epub: false,
    };
    pipeline.run(&mut book).map_err(|e| e.to_string())?;
    sanitize_for_export(&mut book, output);
    if output == "pdf" {
        let pdf_opts = pdf_export::PdfExportOptions {
            conversion: &conv_opts,
            margin_left: opts.pdf_margin_left,
            margin_right: opts.pdf_margin_right,
            margin_top: opts.pdf_margin_top,
            margin_bottom: opts.pdf_margin_bottom,
            page_numbers: opts.pdf_page_numbers,
            header_template: opts.pdf_header_template.as_deref(),
            footer_template: opts.pdf_footer_template.as_deref(),
        };
        let bytes = pdf_export::export_pdf_bytes(&book, &pdf_opts)?;
        return write_atomic(destination, &bytes);
    }
    let export_fmt = match output {
        "kepub" if has_kobo_markup(&book) => "epub",
        "oebzip" => "oeb",
        _ => output,
    };
    let mut bytes = book
        .export_format_bytes_with_options(export_fmt, &conv_opts)
        .map_err(|e| e.to_string())?;
    if matches!(output, "epub" | "kepub" | "oeb" | "oebzip") {
        bytes = patch_epub_export(bytes, export_fmt == "kepub").map_err(|e| e.to_string())?;
    }
    if output == "oeb" {
        return extract_oeb_zip_atomic(&bytes, destination);
    }
    write_atomic(destination, &bytes)
}

/// Formats with a native embedded metadata writer. Some device drivers (notably
/// POBI) intentionally pass formats through when stock has no registered writer.
pub const WRITABLE_METADATA: &[&str] = &[
    "azw", "azw3", "azw4", "docm", "docx", "epub", "epub3", "fb2", "fbz", "htmlz", "kepub", "kfx",
    "mobi", "odt", "oebzip", "pdb", "pdf", "pobi", "prc", "rtf", "txtz", "updb",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MetadataTarget {
    Library,
    Device,
}

/// Drop empty and semantic-null values on device sends (`apply_null=False`)
/// so blank or sentinel library fields never wipe existing embedded metadata.
fn retain_non_empty_for_device(fields: &mut BTreeMap<String, String>) {
    fields.retain(|k, v| {
        let trimmed = v.trim();
        if trimmed.is_empty() {
            return false;
        }
        match k.as_str() {
            "identifiers" => !edit::split_identifier_pairs(trimmed)
                .is_ok_and(|pairs| pairs.iter().all(|(_, val)| val.is_empty())),
            "user_metadata" => {
                !serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(trimmed)
                    .is_ok_and(|m| m.is_empty())
            }
            "languages" => metadata::split_comma_tags(trimmed).any(|tok| {
                metadata::canonical_language_opt(tok)
                    .is_some_and(|code| !code.eq_ignore_ascii_case("und"))
            }),
            "pubdate" => !metadata::is_undefined_pubdate(trimmed),
            "tags" => metadata::split_comma_tags(trimmed).next().is_some(),
            "authors" => !edit::split_authors(trimmed).is_empty(),
            "rating" => trimmed
                .parse::<f64>()
                .is_ok_and(|r| r.is_finite() && r > 0.0),
            _ => true,
        }
    });
    if !fields.contains_key("series") {
        fields.remove("series_index");
    }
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
        if kindle_authors::mobi_output_settings(ext.as_str()).prefer_author_sort
            && let Some(sort) = fields
                .get("author_sort")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && (!for_device || !edit::split_authors(s).is_empty()))
                .map(str::to_owned)
        {
            fields.insert("authors".into(), sort);
        }
        fields.retain(|key, _| {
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
        if for_device {
            retain_non_empty_for_device(&mut fields);
            if fields.get("comments").is_some_and(|c| {
                kindle_metadata::strip_calibre_annotations(c)
                    .trim()
                    .is_empty()
            }) {
                fields.remove("comments");
            }
            if fields
                .get("languages")
                .is_some_and(|l| kindle_metadata::primary_language(l).is_none())
            {
                fields.remove("languages");
            }
        }
        if let Some(ids) = fields.get("identifiers").cloned() {
            let pairs = edit::split_identifier_pairs(&ids)?;
            let filtered: Vec<String> = pairs
                .iter()
                .filter(|(key, val)| {
                    (key == "isbn" && metadata::normalize_isbn_value(val).is_some())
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
        if for_device {
            retain_non_empty_for_device(&mut fields);
            return pdf_metadata::edit_with_options(path, &fields, true);
        }
    } else if matches!(ext.as_str(), "fb2" | "fbz") {
        fields.retain(|k, _| fb2_metadata::FIELDS.contains(&k.as_str()));
        if for_device
            && let Some(ids) = fields.get("identifiers")
            && edit::split_identifier_pairs(ids).is_ok_and(|pairs| {
                !pairs
                    .iter()
                    .any(|(k, v)| k == "isbn" && metadata::normalize_isbn_value(v).is_some())
            })
        {
            fields.remove("identifiers");
        }
    } else if ext == "odt" {
        fields.retain(|k, _| odt_metadata::FIELDS.contains(&k.as_str()));
        if for_device {
            retain_non_empty_for_device(&mut fields);
            return odt_metadata::edit_with_options(path, &fields, true);
        }
    } else if ext == "rtf" {
        fields.retain(|k, _| rtf_metadata::FIELDS.contains(&k.as_str()));
    } else if matches!(ext.as_str(), "pdb" | "updb") {
        let supported = pdb_metadata::supported_fields(path);
        fields.retain(|k, _| supported.contains(&k.as_str()));
        if for_device
            && let Some(ids) = fields.get("identifiers")
            && edit::split_identifier_pairs(ids).is_ok_and(|pairs| {
                !pairs
                    .iter()
                    .any(|(k, v)| k == "isbn" && !v.trim().is_empty())
            })
        {
            fields.remove("identifiers");
        }
    } else if ext == "kfx" {
        fields.retain(|k, _| {
            kfx_metadata::FIELDS.contains(&k.as_str()) && (!for_device || k != "identifiers")
        });
    } else if matches!(ext.as_str(), "docx" | "docm") {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "title" | "authors" | "comments" | "publisher" | "tags" | "languages"
            )
        });
        if for_device {
            retain_non_empty_for_device(&mut fields);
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
        if for_device {
            retain_non_empty_for_device(&mut fields);
            return edit::edit_epub(path, &fields, cover, true);
        }
    }
    if for_device {
        retain_non_empty_for_device(&mut fields);
    }
    edit_metadata(path, &fields, cover)
}

/// Patch ONLY manifest `text/css` entries inside an EPUB ZIP in-place (stripping
/// `@page` rules and/or `widows`/`orphans` declarations and appending `extra_css`),
/// copying every other ZIP entry raw without re-encoding or modifying HTML/OPF/fonts/spine.
pub fn patch_epub_css(
    path: &Path,
    extra_css: &str,
    remove_at_page: bool,
    remove_widows_orphans: bool,
) -> Result<(), String> {
    let extra = extra_css.trim();
    if extra.is_empty() && !remove_at_page && !remove_widows_orphans {
        return Ok(());
    }
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let original = file.metadata().map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    if archive.index_for_name("META-INF/signatures.xml").is_some() {
        return Err("Editing would invalidate this EPUB’s digital signatures.".into());
    }
    let package = metadata::package_path(&mut archive)?;
    let opf = metadata::xml(&mut archive, &package)?;
    let doc = metadata::parse_xml_dtd(&opf).map_err(|e| e.to_string())?;
    let css_paths: std::collections::BTreeSet<String> = doc
        .descendants()
        .filter(|n| {
            n.tag_name().name() == "item"
                && n.attribute("media-type")
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("text/css"))
        })
        .filter_map(|n| n.attribute("href"))
        .filter_map(|h| metadata::resolve(&package, h))
        .collect();
    if css_paths.is_empty() {
        return Ok(());
    }
    let mut patched: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for css_path in css_paths {
        let Ok(raw_bytes) = metadata::entry(&mut archive, &css_path, 64 * 1024 * 1024) else {
            continue;
        };
        let decoded = decode_css_bytes(&raw_bytes);
        let mut updated = clean_css(&decoded, remove_at_page, remove_widows_orphans);
        if !extra.is_empty() {
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(extra);
            updated.push('\n');
        }
        if updated != decoded {
            let updated_bytes = rewrite_css_charset_to_utf8(&updated).into_bytes();
            if updated_bytes != raw_bytes {
                patched.insert(css_path, updated_bytes);
            }
        }
    }
    if patched.is_empty() {
        return Ok(());
    }
    metadata::save_edited_with_meta(
        path,
        &original,
        Some((
            false,
            "This EPUB changed during CSS patching. Reopen it and try again.",
        )),
        move |out| {
            let mut writer = zip::ZipWriter::new(out);
            writer
                .set_raw_comment(archive.comment().to_vec().into_boxed_slice())
                .map_err(|e| e.to_string())?;
            for i in 0..archive.len() {
                let entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let name = entry.name().map_err(|e| e.to_string())?.into_owned();
                if let Some(data) = patched.get(&name) {
                    writer
                        .start_file(name, entry.options())
                        .map_err(|e| e.to_string())?;
                    writer.write_all(data).map_err(|e| e.to_string())?;
                } else {
                    writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
                }
            }
            writer.finish().map_err(|e| e.to_string())?;
            drop(archive);
            Ok(())
        },
    )
}

/// Select a record-preserving embedded metadata editor for the original file.
pub fn edit_metadata(
    path: &Path,
    fields: &BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<(), String> {
    match format(path)?.as_str() {
        "epub" | "kepub" | "htmlz" | "txtz" | "oebzip" => {
            edit::edit_epub(path, fields, cover, false)
        }
        "docx" | "docm" => docx_metadata::edit(path, fields, cover),
        "fb2" | "fbz" => fb2_metadata::edit(path, fields, cover),
        "pdf" => pdf_metadata::edit(path, fields),
        "odt" => odt_metadata::edit(path, fields),
        "rtf" => rtf_metadata::edit(path, fields),
        "pdb" | "updb" => pdb_metadata::edit(path, fields),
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
        let convert = |text| replacement::for_conversion(re.as_str(), text);
        for (raw, expected) in [
            (r"\$1", r"\$1"),
            (r"\0", "\0"),
            (r"\101", "A"),
            (r"\0441", "$1"),
            (r"\012", "\n"),
            (r"\1", "foo"),
            (r"\g<1>1", "foo1"),
            (r"\b\f\v\a", "\x08\x0c\x0b\x07"),
        ] {
            assert_eq!(
                re.replace_all("foo", convert(raw).unwrap()),
                expected,
                "{raw}"
            );
        }
        for raw in [r"\g<missing>", r"\2", r"\400", r"\x"] {
            assert!(convert(raw).is_err(), "{raw}");
        }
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

    #[test]
    fn edit_library_metadata_kindle_null_edge_cases_match_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, "Hello world.\n").unwrap();

        for ext in ["mobi", "azw3"] {
            let book = dir.path().join(format!("book.{ext}"));
            convert(&src, &book).unwrap();

            let seed = || {
                edit_library_metadata(
                    &book,
                    BTreeMap::from([
                        ("title".into(), "Old title".into()),
                        ("comments".into(), "Old comments".into()),
                        ("languages".into(), "fr".into()),
                        (
                            "identifiers".into(),
                            "isbn:9780261102217,mobi-asin:B00KEEP123".into(),
                        ),
                    ]),
                    None,
                    MetadataTarget::Library,
                )
                .unwrap();
            };

            // 1. Annotation-only comments preserve EXTH 103 on Device and clear it on Library.
            for ann_only in [
                r#"<div class="user_annotations">Note</div>"#,
                r#"  <hr class="annotations_divider" /><div class="user_annotations">Note</div>"#,
            ] {
                seed();
                edit_library_metadata(
                    &book,
                    BTreeMap::from([
                        ("title".into(), "New title".into()),
                        ("comments".into(), ann_only.into()),
                    ]),
                    None,
                    MetadataTarget::Device,
                )
                .unwrap();
                assert_eq!(
                    read_metadata(&book).unwrap().comments.as_deref(),
                    Some("Old comments"),
                    "{ext}: annotation-only comments must preserve EXTH 103 on Device"
                );

                edit_library_metadata(
                    &book,
                    BTreeMap::from([
                        ("title".into(), "New title".into()),
                        ("comments".into(), ann_only.into()),
                    ]),
                    None,
                    MetadataTarget::Library,
                )
                .unwrap();
                assert_eq!(
                    read_metadata(&book).unwrap().comments,
                    None,
                    "{ext}: annotation-only comments must clear EXTH 103 on Library"
                );
            }

            // 2. Unrecognized language preserves fra on Device, clears to [] on Library;
            //    "xx-garbage, fr" picks fr; "haw" writes haw and resets header locale offset 92 to 0.
            seed();
            edit_library_metadata(
                &book,
                BTreeMap::from([("languages".into(), "xx-garbage".into())]),
                None,
                MetadataTarget::Device,
            )
            .unwrap();
            assert_eq!(read_metadata(&book).unwrap().languages, vec!["fra"]);

            edit_library_metadata(
                &book,
                BTreeMap::from([("languages".into(), "xx-garbage".into())]),
                None,
                MetadataTarget::Library,
            )
            .unwrap();
            assert!(read_metadata(&book).unwrap().languages.is_empty());

            edit_library_metadata(
                &book,
                BTreeMap::from([("languages".into(), "xx-garbage, fr".into())]),
                None,
                MetadataTarget::Library,
            )
            .unwrap();
            assert_eq!(read_metadata(&book).unwrap().languages, vec!["fra"]);

            edit_library_metadata(
                &book,
                BTreeMap::from([("languages".into(), "haw".into())]),
                None,
                MetadataTarget::Library,
            )
            .unwrap();
            assert_eq!(read_metadata(&book).unwrap().languages, vec!["haw"]);
            let raw = fs::read(&book).unwrap();
            let rec0_off = crate::be_u32(&raw, 78).unwrap() as usize;
            assert_eq!(
                crate::be_u32(&raw, rec0_off + 92),
                Some(0),
                "{ext}: MOBI header locale offset 92 must reset to 0 for haw"
            );

            // 3. Invalid ISBN preserves valid EXTH 104 on Device and clears EXTH 104 on Library
            //    while keeping mobi-asin.
            seed();
            edit_library_metadata(
                &book,
                BTreeMap::from([("identifiers".into(), "isbn:1234".into())]),
                None,
                MetadataTarget::Device,
            )
            .unwrap();
            let dev_meta = read_metadata(&book).unwrap();
            assert_eq!(
                dev_meta.identifiers.get("isbn").map(String::as_str),
                Some("9780261102217"),
                "{ext}: invalid ISBN must preserve valid EXTH 104 on Device"
            );
            assert_eq!(
                dev_meta.identifiers.get("mobi-asin").map(String::as_str),
                Some("B00KEEP123")
            );

            edit_library_metadata(
                &book,
                BTreeMap::from([("identifiers".into(), "isbn:1234".into())]),
                None,
                MetadataTarget::Library,
            )
            .unwrap();
            let lib_meta = read_metadata(&book).unwrap();
            assert_eq!(
                lib_meta.identifiers.get("isbn"),
                None,
                "{ext}: invalid ISBN must clear EXTH 104 on Library"
            );
            assert_eq!(
                lib_meta.identifiers.get("mobi-asin").map(String::as_str),
                Some("B00KEEP123")
            );
        }
    }

    #[test]
    fn patch_epub3_series_refines_avoids_existing_collection_1_id() {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("OEBPS/content.opf", opts).unwrap();
            w.write_all(
                br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata><meta id="collection-1" property="belongs-to-collection">Existing</meta><meta property="belongs-to-collection">Series B</meta><meta property="group-position">3</meta></metadata></package>"#,
            )
            .unwrap();
            w.finish().unwrap();
        }
        let patched = patch_epub_export(buf, false).unwrap();
        let mut z = zip::ZipArchive::new(io::Cursor::new(patched)).unwrap();
        let mut opf = String::new();
        z.by_name("OEBPS/content.opf")
            .unwrap()
            .read_to_string(&mut opf)
            .unwrap();
        assert!(
            opf.contains(r#"id="collection-2">Series B</meta>"#),
            "{opf}"
        );
        assert!(
            opf.contains(r##"refines="#collection-2" property="collection-type">series</meta>"##),
            "{opf}"
        );
        assert!(
            opf.contains(r##"refines="#collection-2" property="group-position">3</meta>"##),
            "{opf}"
        );
        roxmltree::Document::parse(&opf).expect("patched OPF must be valid XML");
    }

    #[test]
    fn replace_html_asset_ref_updates_attributes_without_corrupting_prose() {
        let html = r#"<html><body style="background:url('images/cover')"><p>We discover the "cover" here.</p><img alt="discover cover" src="dir.v1/cover"/><image xlink:href="../cover?v=1"/></body></html>"#;
        let out = replace_html_asset_ref(html, "cover", "cover.jpg");
        assert!(
            out.contains(r#"<p>We discover the "cover" here.</p>"#),
            "{out}"
        );
        assert!(out.contains(r#"alt="discover cover""#), "{out}");
        assert!(out.contains(r#"src="dir.v1/cover.jpg""#), "{out}");
        assert!(out.contains(r#"xlink:href="../cover.jpg?v=1""#), "{out}");
        assert!(out.contains(r#"url('images/cover.jpg')"#), "{out}");
    }

    #[test]
    fn strip_widows_and_orphans_respects_css_comments_strings_and_selectors() {
        // Comment containing `widows: 2` must stay intact and not eat `*/` or the following selector.
        assert_eq!(
            strip_widows_and_orphans(
                "/* widows: 2 */ p { color: red; } body { orphans: 3; font-size: 1em; }"
            ),
            "/* widows: 2 */ p { color: red; } body { font-size: 1em; }"
        );
        // String literals must stay untouched while real declarations are stripped.
        assert_eq!(
            strip_widows_and_orphans(
                r#"p::before { content: "widows: 2; orphans: 3;"; widows: 2; } q[data-x='orphans: 4'] { orphans: 2 !important; color: blue; }"#
            ),
            r#"p::before { content: "widows: 2; orphans: 3;"; } q[data-x='orphans: 4'] { color: blue; }"#
        );
        // Custom properties, hyphenated identifiers, selectors, and @supports must stay intact.
        assert_eq!(
            strip_widows_and_orphans(
                "widows:hover { --widows: 2; my-orphans: 3; widows-count: 2; widows: 2; color: green; }"
            ),
            "widows:hover { --widows: 2; my-orphans: 3; widows-count: 2; color: green; }"
        );
        assert_eq!(
            strip_widows_and_orphans("@supports ( widows: 2 ) { p { orphans: 3 } }"),
            "@supports ( widows: 2 ) { p { } }"
        );
        // Inline comment inside declaration must not leave dangling `/*` or eat subsequent rules.
        assert_eq!(
            strip_widows_and_orphans("p { /* keep */ widows /* c */ : 2 /* c2 */ ; color: navy; }"),
            "p { /* keep */ color: navy; }"
        );
        // Unquoted url(...) and backslash escapes must stay untouched.
        assert_eq!(
            strip_widows_and_orphans(
                "body { background: url(data:text/plain;widows:2); orphans: 3; }"
            ),
            "body { background: url(data:text/plain;widows:2); }"
        );
        assert_eq!(
            strip_widows_and_orphans(r"p { content: \widows: 2; }"),
            r"p { content: \widows: 2; }"
        );
    }

    #[test]
    fn strip_at_page_and_patch_epub_css_handle_urls_escapes_braces_and_charsets() {
        assert_eq!(
            strip_at_page_rules("body { background: url(images/@page.png) } p { color: blue; }"),
            "body { background: url(images/@page.png) } p { color: blue; }"
        );
        assert_eq!(
            strip_at_page_rules(r".foo\@page { color: red; }"),
            r".foo\@page { color: red; }"
        );
        assert_eq!(
            strip_at_page_rules("@media print { @page } p { color: blue; }"),
            "@media print { } p { color: blue; }"
        );
        assert_eq!(
            strip_at_page_rules("@page { background: url(img/foo}bar.png); } p { color: blue; }"),
            " p { color: blue; }"
        );

        // patch_epub_css decodes ISO-8859-1 and UTF-16LE @charset stylesheets and rewrites @charset to UTF-8.
        let dir = tempfile::tempdir().unwrap();
        let epub = dir.path().join("charsets.epub");
        let mut iso_css = Vec::new();
        iso_css.extend_from_slice(b"@charset \"ISO-8859-1\";\n@page { margin: 1cm; }\n/* caf");
        iso_css.push(0xE9);
        iso_css.extend_from_slice(b" */\nbody { color: black; }\n");

        let utf16_src = "@charset \"UTF-16\";\n@page { margin: 2cm; }\np { content: \"café\"; }\n";
        let mut utf16_css = vec![0xFF, 0xFE];
        for u in utf16_src.encode_utf16() {
            utf16_css.extend_from_slice(&u.to_le_bytes());
        }

        let utf8_src = "@charset \"UTF-8\";\nbody { widows: 2; color: green; }\n";
        {
            let file = fs::File::create(&epub).unwrap();
            let mut z = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>CSS</dc:title></metadata><manifest><item id="c1" href="iso.css" media-type="text/css"/><item id="c2" href="utf16.css" media-type="text/css"/><item id="c3" href="utf8.css" media-type="text/css"/></manifest><spine/></package>"#).unwrap();
            z.start_file("iso.css", opts).unwrap();
            z.write_all(&iso_css).unwrap();
            z.start_file("utf16.css", opts).unwrap();
            z.write_all(&utf16_css).unwrap();
            z.start_file("utf8.css", opts).unwrap();
            z.write_all(utf8_src.as_bytes()).unwrap();
            z.finish().unwrap();
        }

        patch_epub_css(&epub, "p { line-height: 1.4; }", true, true).unwrap();
        let mut z = zip::ZipArchive::new(fs::File::open(&epub).unwrap()).unwrap();
        let mut read_entry = |name: &str| {
            let mut s = String::new();
            z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
            s
        };
        let iso_out = read_entry("iso.css");
        assert!(iso_out.starts_with(r#"@charset "UTF-8";"#), "{iso_out}");
        assert!(iso_out.contains("/* café */"), "{iso_out}");
        assert!(!iso_out.contains("@page"), "{iso_out}");
        assert!(iso_out.contains("line-height: 1.4;"), "{iso_out}");

        let utf16_out = read_entry("utf16.css");
        assert!(utf16_out.starts_with(r#"@charset "UTF-8";"#), "{utf16_out}");
        assert!(utf16_out.contains(r#"content: "café""#), "{utf16_out}");
        assert!(!utf16_out.contains("@page"), "{utf16_out}");

        let utf8_out = read_entry("utf8.css");
        assert!(utf8_out.starts_with(r#"@charset "UTF-8";"#), "{utf8_out}");
        assert!(!utf8_out.contains("widows"), "{utf8_out}");
    }

    #[test]
    fn device_target_semantic_null_fields_preserve_embedded_metadata_across_formats() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("book.txt");
        fs::write(&src, "Hello world.\n").unwrap();

        let semantic_null_payload = || {
            BTreeMap::from([
                ("languages".into(), "und, xx-garbage".into()),
                ("pubdate".into(), "0101-01-01T00:00:00Z".into()),
                ("tags".into(), " , , ".into()),
                ("authors".into(), " & & ".into()),
                ("series".into(), "   ".into()),
                ("series_index".into(), "1.0".into()),
                ("rating".into(), "0".into()),
                ("title".into(), "Device Updated Title".into()),
            ])
        };

        // 1. EPUB (exercises all 6 semantic-null fields: languages, pubdate, tags, authors, series_index, rating)
        let epub = dir.path().join("book.epub");
        convert(&src, &epub).unwrap();
        edit_metadata(
            &epub,
            &BTreeMap::from([
                ("title".into(), "Original Title".into()),
                ("authors".into(), "Ursula K. Le Guin".into()),
                ("languages".into(), "fr".into()),
                ("pubdate".into(), "1969-03-01".into()),
                ("tags".into(), "Sci-Fi, Classic".into()),
                ("series".into(), "Hainish Cycle".into()),
                ("series_index".into(), "4.0".into()),
                ("rating".into(), "8".into()),
            ]),
            None,
        )
        .unwrap();
        edit_library_metadata(&epub, semantic_null_payload(), None, MetadataTarget::Device)
            .unwrap();
        let epub_after = read_metadata(&epub).unwrap();
        assert_eq!(epub_after.title, "Device Updated Title");
        assert_eq!(epub_after.authors, vec!["Ursula K. Le Guin"]);
        assert_eq!(epub_after.languages, vec!["fra"]);
        assert_eq!(epub_after.pubdate.as_deref(), Some("1969-03-01"));
        assert_eq!(epub_after.tags, vec!["Sci-Fi", "Classic"]);
        assert_eq!(epub_after.series.as_deref(), Some("Hainish Cycle"));
        assert_eq!(epub_after.series_index, Some(4.0));
        assert_eq!(epub_after.rating, Some(8.0));

        // 2. Kindle MOBI (routed through retain_non_empty_for_device on Device sends)
        let mobi = dir.path().join("book.mobi");
        convert(&src, &mobi).unwrap();
        edit_library_metadata(
            &mobi,
            BTreeMap::from([
                ("title".into(), "Original Mobi".into()),
                ("authors".into(), "Frank Herbert".into()),
                ("languages".into(), "de".into()),
                ("pubdate".into(), "1965-08-01".into()),
                ("tags".into(), "Desert, Epic".into()),
            ]),
            None,
            MetadataTarget::Library,
        )
        .unwrap();
        edit_library_metadata(&mobi, semantic_null_payload(), None, MetadataTarget::Device)
            .unwrap();
        let mobi_after = read_metadata(&mobi).unwrap();
        assert_eq!(mobi_after.title, "Device Updated Title");
        assert_eq!(mobi_after.authors, vec!["Frank Herbert"]);
        assert_eq!(mobi_after.languages, vec!["deu"]);
        assert!(
            mobi_after
                .pubdate
                .as_deref()
                .is_some_and(|d| d.starts_with("1965-08-01")),
            "expected preserved pubdate, got {:?}",
            mobi_after.pubdate
        );
        assert_eq!(mobi_after.tags, vec!["Desert", "Epic"]);

        // 3. PDF (exercises all 6 semantic-null fields via XMP + Info)
        let pdf = dir.path().join("book.pdf");
        {
            use lopdf::dictionary;
            let mut doc = lopdf::Document::with_version("1.4");
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                lopdf::Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![lopdf::Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog_id = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
            });
            doc.trailer.set("Root", catalog_id);
            let mut out = Vec::new();
            doc.save_to(&mut out).unwrap();
            fs::write(&pdf, out).unwrap();
        }
        edit_metadata(
            &pdf,
            &BTreeMap::from([
                ("title".into(), "Original PDF".into()),
                ("authors".into(), "Octavia Butler".into()),
                ("languages".into(), "es".into()),
                ("pubdate".into(), "1979-06-01".into()),
                ("tags".into(), "TimeTravel".into()),
                ("series".into(), "Patternist".into()),
                ("series_index".into(), "3.0".into()),
                ("rating".into(), "9".into()),
            ]),
            None,
        )
        .unwrap();
        edit_library_metadata(&pdf, semantic_null_payload(), None, MetadataTarget::Device).unwrap();
        let pdf_after = read_metadata(&pdf).unwrap();
        assert_eq!(pdf_after.title, "Device Updated Title");
        assert_eq!(pdf_after.authors, vec!["Octavia Butler"]);
        assert_eq!(pdf_after.languages, vec!["spa"]);
        assert_eq!(pdf_after.pubdate.as_deref(), Some("1979-06-01"));
        assert_eq!(pdf_after.tags, vec!["TimeTravel"]);
        assert_eq!(pdf_after.series.as_deref(), Some("Patternist"));
        assert_eq!(pdf_after.series_index, Some(3.0));
        assert_eq!(pdf_after.rating, Some(9.0));

        // 4. DOCX (languages, tags, authors)
        let docx = dir.path().join("book.docx");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&docx).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("[Content_Types].xml", o).unwrap();
            z.write_all(
                br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
            )
            .unwrap();
            z.start_file("_rels/.rels", o).unwrap();
            z.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/></Relationships>"#).unwrap();
            z.start_file("docProps/core.xml", o).unwrap();
            z.write_all(br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Original Docx</dc:title><dc:creator>Gene Wolfe</dc:creator><dc:language>it</dc:language><cp:keywords>Speculative, Solar</cp:keywords></cp:coreProperties>"#).unwrap();
            z.finish().unwrap();
        }
        edit_library_metadata(&docx, semantic_null_payload(), None, MetadataTarget::Device)
            .unwrap();
        let docx_after = read_metadata(&docx).unwrap();
        assert_eq!(docx_after.title, "Device Updated Title");
        assert_eq!(docx_after.authors, vec!["Gene Wolfe"]);
        assert_eq!(docx_after.languages, vec!["ita"]);
        assert_eq!(docx_after.tags, vec!["Speculative", "Solar"]);

        // 5. ODT (languages, pubdate, tags, authors, series_index, rating)
        let odt = dir.path().join("book.odt");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&odt).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("meta.xml", o).unwrap();
            z.write_all(br#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>Original ODT</dc:title></office:meta></office:document-meta>"#).unwrap();
            z.finish().unwrap();
        }
        edit_metadata(
            &odt,
            &BTreeMap::from([
                ("title".into(), "Original ODT".into()),
                ("authors".into(), "Stanislaw Lem".into()),
                ("languages".into(), "pl".into()),
                ("pubdate".into(), "1961-01-01".into()),
                ("tags".into(), "Philosophy".into()),
                ("series".into(), "Pilot Pirx".into()),
                ("series_index".into(), "2.0".into()),
                ("rating".into(), "10".into()),
            ]),
            None,
        )
        .unwrap();
        edit_library_metadata(&odt, semantic_null_payload(), None, MetadataTarget::Device).unwrap();
        let odt_after = read_metadata(&odt).unwrap();
        assert_eq!(odt_after.title, "Device Updated Title");
        assert_eq!(odt_after.authors, vec!["Stanislaw Lem"]);
        assert_eq!(odt_after.languages, vec!["pol"]);
        assert_eq!(odt_after.pubdate.as_deref(), Some("1961-01-01"));
        assert_eq!(odt_after.tags, vec!["Philosophy"]);
        assert_eq!(odt_after.series.as_deref(), Some("Pilot Pirx"));
        assert_eq!(odt_after.series_index, Some(2.0));
        assert_eq!(odt_after.rating, Some(10.0));

        // Direct unit check on retain_non_empty_for_device for edge cases (negative rating, "xx-garbage", etc.)
        let mut fields = BTreeMap::from([
            ("languages".into(), "xx-garbage".into()),
            ("pubdate".into(), "0101-01-01".into()),
            ("tags".into(), ", ".into()),
            ("authors".into(), " & ".into()),
            ("series".into(), String::new()),
            ("series_index".into(), "1.0".into()),
            ("rating".into(), "-2.0".into()),
        ]);
        retain_non_empty_for_device(&mut fields);
        assert!(
            fields.is_empty(),
            "expected all semantic-nulls dropped: {fields:?}"
        );
    }

    #[test]
    fn device_target_merges_identifiers_while_library_target_replaces_them() {
        let dir = tempfile::tempdir().unwrap();
        let opts = zip::write::SimpleFileOptions::default();

        let write_epub = |name: &str, opf: &str| {
            let path = dir.path().join(name);
            let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            z.start_file(
                "mimetype",
                opts.compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            z.write_all(b"application/epub+zip").unwrap();
            z.start_file("META-INF/container.xml", opts).unwrap();
            z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
            z.start_file("content.opf", opts).unwrap();
            z.write_all(opf.as_bytes()).unwrap();
            z.start_file("ch1.xhtml", opts).unwrap();
            z.write_all(
                b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Hi</p></body></html>",
            )
            .unwrap();
            z.finish().unwrap();
            path
        };

        let epub2 = write_epub(
            "book2.epub",
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Original EPUB2</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid" opf:scheme="UUID">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
    <dc:identifier opf:scheme="ISBN">9780140449136</dc:identifier>
    <dc:identifier opf:scheme="DOI">10.1000/orig</dc:identifier>
  </metadata>
  <manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
        );

        let epub3 = write_epub(
            "book3.epub",
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Original EPUB3</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid">urn:uuid:22222222-2222-2222-2222-222222222222</dc:identifier>
    <dc:identifier>urn:isbn:9780140449136</dc:identifier>
    <dc:identifier>doi:10.1000/orig</dc:identifier>
    <meta property="dcterms:modified">2024-01-01T00:00:00Z</meta>
  </metadata>
  <manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#,
        );

        let write_extz = |name: &str, body_name: &str| {
            let path = dir.path().join(name);
            let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            z.start_file("metadata.opf", opts).unwrap();
            z.write_all(br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>Original EXTZ</dc:title>
    <dc:creator>Author</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="uid" opf:scheme="UUID">urn:uuid:33333333-3333-3333-3333-333333333333</dc:identifier>
    <dc:identifier opf:scheme="ISBN">9780140449136</dc:identifier>
    <dc:identifier opf:scheme="DOI">10.1000/orig</dc:identifier>
  </metadata>
</package>"#).unwrap();
            z.start_file(body_name, opts).unwrap();
            z.write_all(b"Hello").unwrap();
            z.finish().unwrap();
            path
        };

        let htmlz = write_extz("book.htmlz", "index.html");
        let txtz = write_extz("book.txtz", "index.txt");

        let odt = dir.path().join("book.odt");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&odt).unwrap());
            z.start_file("meta.xml", opts).unwrap();
            z.write_all(br#"<?xml version="1.0" encoding="utf-8"?><office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>Original ODT</dc:title></office:meta></office:document-meta>"#).unwrap();
            z.finish().unwrap();
            edit_metadata(
                &odt,
                &BTreeMap::from([(
                    "identifiers".into(),
                    "isbn:9780140449136,doi:10.1000/orig".into(),
                )]),
                None,
            )
            .unwrap();
        }

        let pdf = dir.path().join("book.pdf");
        {
            use lopdf::dictionary;
            let mut doc = lopdf::Document::with_version("1.4");
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                lopdf::Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![lopdf::Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog_id = doc.add_object(dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
            });
            doc.trailer.set("Root", catalog_id);
            let mut out = Vec::new();
            doc.save_to(&mut out).unwrap();
            fs::write(&pdf, out).unwrap();
            edit_metadata(
                &pdf,
                &BTreeMap::from([
                    ("title".into(), "Original PDF".into()),
                    (
                        "identifiers".into(),
                        "isbn:9780140449136,doi:10.1000/orig".into(),
                    ),
                ]),
                None,
            )
            .unwrap();
        }

        for (label, path) in [
            ("EPUB 2", &epub2),
            ("EPUB 3", &epub3),
            ("HTMLZ", &htmlz),
            ("TXTZ", &txtz),
            ("ODT", &odt),
            ("PDF", &pdf),
        ] {
            // Device send merges incoming identifiers on top of embedded schemes.
            edit_library_metadata(
                path,
                BTreeMap::from([
                    ("title".into(), "Sent Title".into()),
                    ("identifiers".into(), "goodreads:12345".into()),
                ]),
                None,
                MetadataTarget::Device,
            )
            .unwrap();
            let after_device = read_metadata(path).unwrap();
            assert_eq!(after_device.title, "Sent Title", "{label}");
            assert_eq!(
                after_device.identifiers.get("isbn").map(String::as_str),
                Some("9780140449136"),
                "{label}: isbn should be preserved on Device target"
            );
            assert_eq!(
                after_device.identifiers.get("doi").map(String::as_str),
                Some("10.1000/orig"),
                "{label}: doi should be preserved on Device target"
            );
            assert_eq!(
                after_device
                    .identifiers
                    .get("goodreads")
                    .map(String::as_str),
                Some("12345"),
                "{label}: incoming goodreads should be added on Device target"
            );

            // Overlapping incoming scheme overwrites existing scheme while keeping non-overlapping ones.
            edit_library_metadata(
                path,
                BTreeMap::from([(
                    "identifiers".into(),
                    "doi:10.1000/updated,goodreads:67890".into(),
                )]),
                None,
                MetadataTarget::Device,
            )
            .unwrap();
            let after_overwrite = read_metadata(path).unwrap();
            assert_eq!(
                after_overwrite.identifiers.get("isbn").map(String::as_str),
                Some("9780140449136"),
                "{label}: isbn should still be preserved"
            );
            assert_eq!(
                after_overwrite.identifiers.get("doi").map(String::as_str),
                Some("10.1000/updated"),
                "{label}: overlapping doi should be updated"
            );
            assert_eq!(
                after_overwrite
                    .identifiers
                    .get("goodreads")
                    .map(String::as_str),
                Some("67890"),
                "{label}: overlapping goodreads should be updated"
            );

            // Library target (apply_null=True) continues replacing identifiers.
            edit_library_metadata(
                path,
                BTreeMap::from([("identifiers".into(), "goodreads:99999".into())]),
                None,
                MetadataTarget::Library,
            )
            .unwrap();
            let after_library = read_metadata(path).unwrap();
            assert_eq!(
                after_library.identifiers.get("isbn"),
                None,
                "{label}: Library target must replace isbn"
            );
            assert_eq!(
                after_library.identifiers.get("doi"),
                None,
                "{label}: Library target must replace doi"
            );
            assert_eq!(
                after_library
                    .identifiers
                    .get("goodreads")
                    .map(String::as_str),
                Some("99999"),
                "{label}: Library target must write goodreads"
            );
        }
    }

    #[test]
    fn sanitize_for_export_handles_unclosed_and_prose_doctype() {
        let mut book = Book::from_bytes(include_bytes!("../tests/fixtures/harbour.epub")).unwrap();
        // Byte 9 falls inside multi-byte UTF-8 'é' (2 bytes at offsets 8..10), and an unclosed
        // `<!doctype` appears in chapter prose (must neither panic nor be hoisted to the front).
        let prose = "<p>helloé Example <!doctype html without closing bracket</p>";
        assert!(!prose.is_char_boundary(9));
        book.sections_mut()[0].raw_html = prose.to_owned();
        sanitize_for_export(&mut book, "epub");
        assert_eq!(
            book.sections()[0].raw_html,
            format!("<!DOCTYPE html>\n{prose}")
        );

        // Leading comment whose byte 9 is non-UTF-8-boundary followed by an unclosed `<!doctype`
        // must also not panic on UTF-8 boundary slicing.
        let unclosed_leading = "<!-- abcé -->\n<!doctype html";
        assert!(!unclosed_leading.is_char_boundary(9));
        book.sections_mut()[0].raw_html = unclosed_leading.to_owned();
        sanitize_for_export(&mut book, "epub");
        assert_eq!(
            book.sections()[0].raw_html,
            format!("<!DOCTYPE html>\n{unclosed_leading}")
        );
    }
}
