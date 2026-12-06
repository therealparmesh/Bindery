//! Native conversion and metadata APIs shared by the catalogue and desktop.
#![forbid(unsafe_code)]

pub mod cover;
pub mod languages;
/// Read Kindle device-side metadata using the same native Ion decoder.
pub use ebook_rs::kfx::ion as kfx_ion;
/// XML document parser shared by ebook packages and device catalogues.
pub use roxmltree as xml;
mod archives;
mod chm;
mod comics;
mod djvu;
mod docx_metadata;
mod word;
pub use word::{DocxNotes, convert_docx};
mod edit;
pub use edit::{edit_epub, split_authors, split_identifier_pairs};
mod epub_options;
mod flow;
pub use epub_options::{EpubOptions, EpubVersion, ImageSize, convert_epub, convert_epub_flow};
pub use flow::{FlowOptions, extract_book};
mod fb2_metadata;
mod haodoo;
mod html_input;
mod kepub;
mod kepub_frontmatter;
mod kobo_css;
mod odt_metadata;
pub mod oeb;
mod pdb_metadata;
mod pdf_metadata;
mod rtf_metadata;
pub use kobo_css::kobo_css_overrides;
mod kepub_input;
pub use kepub::{KepubOptions, convert_kepub, convert_kepub_flow, kepubify_epub};
pub use metadata::epub_has_encrypted_content;
pub mod kfx_metadata;
mod kindle_metadata;
pub use kindle_metadata::page_text::mobi_page_text;
mod legacy;
mod legacy_content;
mod metadata;
mod search_text;
mod snb;
mod text_output;
pub use search_text::searchable_text;
mod textile;
pub use metadata::{BookMetadata, read_metadata, read_opf_metadata};

/// Decode an ebook XML resource using its BOM and encoding declaration.
pub fn decode_xml_text(bytes: &[u8], name: &str) -> Result<String, String> {
    metadata::decode_xml(bytes, name).map(|(text, _)| text)
}
pub use text_output::{TextFormatting, TextOptions, convert_text};

use ebook_rs::Book;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub const OUTPUT_FORMATS: &[&str] = &[
    "azw3", "docx", "epub", "fb2", "htmlz", "kepub", "lit", "mobi", "oeb", "pdb", "pmlz", "rb",
    "rtf", "snb", "tcr", "txt", "txtz", "zip",
];
pub const INPUT_FORMATS: &[&str] = &[
    "azw", "azw3", "azw4", "cb7", "cbc", "cbr", "cbz", "chm", "djv", "djvu", "docm", "docx",
    "epub", "fb2", "fbz", "htm", "html", "htmlz", "kepub", "lit", "markdown", "md", "mobi", "odt",
    "opf", "pdb", "pml", "pmlz", "pobi", "prc", "rar", "rb", "rtf", "snb", "shtm", "shtml", "tcr",
    "text", "textile", "txt", "txtz", "updb", "xhtm", "xhtml", "zip",
];

fn format(path: &Path) -> Result<String, String> {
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

fn open_book(path: &Path, format: &str) -> Result<Book, String> {
    if !INPUT_FORMATS.contains(&format) {
        return Err(format!("Unsupported input format: {format}"));
    }
    let name = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or("Unknown");
    let result = match format {
        "htm" | "html" | "shtm" | "shtml" | "xhtm" | "xhtml" => {
            ebook_rs::formats::parse_html(&fs::read(path).map_err(|e| e.to_string())?, name)
        }
        "textile" => return textile::open(path, name),
        "txt" | "text" | "md" | "markdown" => ebook_rs::TxtBook::parse(
            &fs::read(path).map_err(|e| e.to_string())?,
            name,
            matches!(format, "md" | "markdown"),
        ),
        "pdb" | "updb" => {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            if matches!(bytes.get(60..68), Some(b"BOOKMTIT" | b"BOOKMTIU")) {
                return haodoo::read(&bytes);
            }
            if bytes.get(60..68) == Some(b"TEXtREAd") {
                return legacy::read_pdb(&bytes);
            }
            Book::from_bytes_with_title(&bytes, name)
        }
        "cb7" | "cbr" | "cbz" => return comics::single(path, name),
        "rar" => return archives::rar_book(path, name),
        "chm" => return chm::open(path, name),
        "cbc" => return comics::open(path, name),
        "djv" | "djvu" => return djvu::open(path, name),
        "pml" => return legacy::open_pml(path, name),
        "rb" => return legacy::read_rb(&fs::read(path).map_err(|e| e.to_string())?, name),
        "snb" => return snb::decode(&fs::read(path).map_err(|e| e.to_string())?),
        "docx" | "docm" => return word::input::open(path),
        "fb2" | "fbz" => return fb2_metadata::open_book(path, name),
        "kepub" => return open_book(kepub_input::cleaned(path)?.path(), "epub"),
        "opf" => return open_opf(path),
        _ => Book::from_file(path),
    };
    result.map_err(|e| format!("Could not open {}: {e}", path.display()))
}

/// Import only the entries declared by the package manifest. Keep filesystem
/// resolution inside the selected package, including when a resource is a symlink.
fn open_opf(path: &Path) -> Result<Book, String> {
    let root = path
        .parent()
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or("Invalid OPF filename")?;
    let package = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(&package).map_err(|e| e.to_string())?;
    let mut archive = ebook_rs::EpubArchive::empty();
    for item in doc.descendants().filter(|n| n.tag_name().name() == "item") {
        let href = item
            .attribute("href")
            .and_then(|v| metadata::resolve(name, v))
            .ok_or("Invalid OPF resource path")?;
        let resource = root
            .join(&href)
            .canonicalize()
            .map_err(|e| format!("{href}: {e}"))?;
        if !resource.starts_with(&root) {
            return Err(format!("OPF resource outside the book directory: {href}"));
        }
        archive.insert(&href, fs::read(resource).map_err(|e| e.to_string())?);
    }
    let escaped = name
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    archive.insert(name, package.into_bytes());
    archive.insert("META-INF/container.xml", format!("<container xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"{escaped}\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>").into_bytes());
    Book::from_archive_with_passphrase(archive, None).map_err(|e| e.to_string())
}

fn kindle_format(ext: &str) -> Option<boko::Format> {
    use boko::Format;
    match ext {
        "epub" | "kepub" => Some(Format::Epub),
        "azw3" => Some(Format::Azw3),
        "azw" | "pobi" | "prc" | "mobi" => Some(Format::Mobi),
        _ => None,
    }
}

/// Convert any supported input format through Calibre 9.20's OEB transform pipeline
/// before encoding the destination format.
pub fn convert_with_pipeline(
    source: &Path,
    destination: &Path,
    pipeline: &oeb::PipelineOptions,
) -> Result<(), String> {
    let input = format(source)?;
    let output = format(destination)?;
    if input == "pdf" || output == "pdf" {
        return Err(
            "PDF conversion is not supported. Store, view, edit metadata, or send PDFs directly."
                .into(),
        );
    }
    if !OUTPUT_FORMATS.contains(&output.as_str()) {
        return Err(format!("Unsupported output format: {output}"));
    }
    if !INPUT_FORMATS.contains(&input.as_str()) {
        return Err(format!("Unsupported input format: {input}"));
    }
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let staged = tmp.path().join("staged.epub");
    let transformed = tmp.path().join("transformed.epub");
    convert(source, &staged)?;
    oeb::transform_epub(&staged, &transformed, pipeline)?;
    if output == "epub" {
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut out = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        io::copy(
            &mut fs::File::open(&transformed).map_err(|e| e.to_string())?,
            out.as_file_mut(),
        )
        .map_err(|e| e.to_string())?;
        out.as_file().sync_all().map_err(|e| e.to_string())?;
        out.persist(destination)
            .map_err(|e| format!("Could not write {}: {}", destination.display(), e.error))?;
        Ok(())
    } else {
        convert(&transformed, destination)
    }
}

/// Convert to a sibling temporary file and replace the destination only after
/// the entire book has been encoded and flushed.
pub fn convert(source: &Path, destination: &Path) -> Result<(), String> {
    let input = format(source)?;
    let output = format(destination)?;
    if input == "pdf" || output == "pdf" {
        return Err(
            "PDF conversion is not supported. Store, view, edit metadata, or send PDFs directly."
                .into(),
        );
    }
    if !OUTPUT_FORMATS.contains(&output.as_str()) {
        return Err(format!("Unsupported output format: {output}"));
    }
    if !INPUT_FORMATS.contains(&input.as_str()) {
        return Err(format!("Unsupported input format: {input}"));
    }
    if html_input::is_html(&input)
        && let Some(epub) = html_input::package(source)?
    {
        return convert(epub.path(), destination);
    }
    if input == "kepub" && output != "kepub" {
        let clean = kepub_input::cleaned(source)?;
        return convert(clean.path(), destination);
    }
    if input != output && matches!(input.as_str(), "epub" | "kepub") {
        metadata::check_epub_content(source)?;
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if output == "oeb" {
        let book = open_book(source, &input)?;
        let dir = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let staged = dir.path().join("book");
        book.export_oeb_dir(&staged).map_err(|e| e.to_string())?;
        fs::rename(staged, destination)
            .map_err(|e| format!("Could not save OEB directory: {e}"))?;
        return Ok(());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    if input == output {
        io::copy(
            &mut fs::File::open(source).map_err(|e| e.to_string())?,
            tmp.as_file_mut(),
        )
        .map_err(|e| e.to_string())?;
    } else if matches!(input.as_str(), "cbz" | "cbr" | "cb7" | "cbc") && output == "epub" {
        let name = source
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("Unknown");
        let bytes = comics::to_epub_bytes(source, &input, name)?;
        tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    } else if output == "kepub" {
        return convert_kepub(source, destination, &KepubOptions::default());
    } else if output == "azw3" && kindle_format(&input).is_none() {
        let dir = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let staged = dir.path().join("staged.epub");
        convert(source, &staged)?;
        return convert(&staged, destination);
    } else if let (Some(src), Some(dst)) = (kindle_format(&input), kindle_format(&output))
        && matches!(output.as_str(), "epub" | "azw3")
    {
        let prepared = if input == "epub" && output == "azw3" {
            epub_options::kindle::prepare(source)?
        } else {
            None
        };
        let path = prepared.as_ref().map_or(source, |f| f.path());
        boko::Book::open_format(path, src)
            .and_then(|book| book.export(dst, tmp.as_file_mut()))
            .map_err(|e| e.to_string())?;
        tmp.flush().map_err(|e| e.to_string())?;
        if output == "azw3" {
            postprocess_azw3(tmp.path(), source)?;
        }
    } else {
        let mut book = open_book(source, &input)?;
        match output.as_str() {
            "mobi" => {
                let bytes = book
                    .export_format_bytes("mobi")
                    .map_err(|e| e.to_string())?;
                tmp.write_all(&bytes).map_err(|e| e.to_string())?;
                tmp.flush().map_err(|e| e.to_string())?;
                postprocess_mobi(tmp.path(), source, &book)?;
            }
            _ => {
                let bytes = match output.as_str() {
                    "htmlz" | "zip" => {
                        word::flatten_links(&mut book)?;
                        book.export_format_bytes(&output)
                            .map_err(|e| e.to_string())?
                    }
                    "docx" => word::encode(&book, DocxNotes::default())?,
                    "txt" => legacy::plain_text(&book)?.into_bytes(),
                    "pdb" => legacy::write_pdb(&book)?,
                    "pmlz" => legacy::pmlz(&book)?,
                    "rb" => legacy::rocket_book(&mut book)?,
                    "snb" => snb::encode(&book)?,
                    "epub" => {
                        let raw = book
                            .export_format_bytes(&output)
                            .map_err(|e| e.to_string())?;
                        normalize_epub_html_chapters(raw)?
                    }
                    _ => book
                        .export_format_bytes(&output)
                        .map_err(|e| e.to_string())?,
                };
                tmp.write_all(&bytes).map_err(|e| e.to_string())?;
            }
        }
    }
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

/// Formats with a native embedded metadata writer. Some device drivers (notably
/// POBI) intentionally pass formats through when stock has no registered writer.
pub const WRITABLE_METADATA: &[&str] = &[
    "pdf", "fb2", "fbz", "odt", "rtf", "pdb", "epub", "kepub", "mobi", "prc", "pobi", "azw",
    "azw3", "azw4", "docx", "txtz", "htmlz",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MetadataTarget {
    Library,
    Device,
}

/// Restrict a full catalogue snapshot to the metadata the target can represent.
/// Explicit edits still report unsupported fields through `edit_metadata`.
pub fn edit_library_metadata(
    path: &Path,
    mut fields: std::collections::BTreeMap<String, String>,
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
        if let Some(ids) = fields.get_mut("identifiers") {
            *ids = ids
                .split(',')
                .filter(|pair| {
                    pair.split_once(':').is_some_and(|(key, _)| {
                        key.trim() == "isbn"
                            || (!for_device
                                && matches!(key.trim(), "mobi-asin" | "asin" | "amazon"))
                    })
                })
                .collect::<Vec<_>>()
                .join(",");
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
    } else if ext == "docx" {
        fields.retain(|key, _| {
            matches!(
                key.as_str(),
                "title" | "authors" | "comments" | "publisher" | "tags" | "languages"
            )
        });
        if for_device {
            return docx_metadata::edit(path, &fields, None);
        }
    }
    if for_device {
        fields.remove("uuid");
    }
    edit_metadata(path, &fields, cover)
}

/// Select a record-preserving embedded metadata editor for the original file.
pub fn edit_metadata(
    path: &Path,
    fields: &std::collections::BTreeMap<String, String>,
    cover: Option<Option<&[u8]>>,
) -> Result<(), String> {
    match format(path)?.as_str() {
        "epub" | "kepub" | "htmlz" | "txtz" => edit_epub(path, fields, cover),
        "docx" => docx_metadata::edit(path, fields, cover),
        "fb2" | "fbz" => fb2_metadata::edit(path, fields, cover),
        "pdf" => pdf_metadata::edit(path, fields),
        "odt" => odt_metadata::edit(path, fields),
        "rtf" => rtf_metadata::edit(path, fields),
        "pdb" => pdb_metadata::edit(path, fields),
        "mobi" | "prc" | "pobi" | "azw" | "azw3" | "azw4" => {
            kindle_metadata::edit(path, fields, cover, false)
        }
        ext => Err(format!(
            "Embedded metadata editing is unavailable for {ext}"
        )),
    }
}

fn synthetic_uuid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::SystemTime;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0u128, |d| d.as_nanos());
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u128(now);
    let a = h1.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let b = h2.finish();
    let bytes: [u8; 16] = [
        (a >> 56) as u8,
        (a >> 48) as u8,
        (a >> 40) as u8,
        (a >> 32) as u8,
        (a >> 24) as u8,
        (a >> 16) as u8,
        (((a >> 8) as u8) & 0x0f) | 0x40,
        a as u8,
        (((b >> 56) as u8) & 0x3f) | 0x80,
        (b >> 48) as u8,
        (b >> 40) as u8,
        (b >> 32) as u8,
        (b >> 24) as u8,
        (b >> 16) as u8,
        (b >> 8) as u8,
        b as u8,
    ];
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn kindle_postprocess_fields(source: &Path) -> std::collections::BTreeMap<String, String> {
    let meta = read_metadata(source).unwrap_or_default();
    let mut fields = std::collections::BTreeMap::new();
    if !meta.title.trim().is_empty() {
        fields.insert("title".into(), meta.title);
    }
    if !meta.authors.is_empty() {
        fields.insert("authors".into(), meta.authors.join(" & "));
    }
    if let Some(publisher) = meta.publisher.filter(|s| !s.trim().is_empty()) {
        fields.insert("publisher".into(), publisher);
    }
    if let Some(comments) = meta.comments.filter(|s| !s.trim().is_empty()) {
        fields.insert("comments".into(), comments);
    }
    if !meta.tags.is_empty() {
        fields.insert("tags".into(), meta.tags.join(", "));
    }
    if let Some(pubdate) = meta.pubdate.filter(|s| !s.trim().is_empty()) {
        fields.insert("pubdate".into(), pubdate);
    }
    if !meta.languages.is_empty() {
        fields.insert("languages".into(), meta.languages.join(", "));
    }
    let mut id_pairs = Vec::new();
    let asin = meta
        .identifiers
        .get("mobi-asin")
        .or_else(|| meta.identifiers.get("asin"))
        .or_else(|| meta.identifiers.get("amazon"))
        .or_else(|| meta.identifiers.get("uuid"))
        .cloned()
        .unwrap_or_else(synthetic_uuid);
    id_pairs.push(format!("mobi-asin:{asin}"));
    if let Some(isbn) = meta.identifiers.get("isbn")
        && !isbn.trim().is_empty()
    {
        id_pairs.push(format!("isbn:{}", isbn.trim()));
    }
    fields.insert("identifiers".into(), id_pairs.join(", "));
    fields
}

fn collect_book_toc(book: &Book) -> Vec<(String, usize, u32)> {
    fn walk(
        items: &[ebook_rs::NavPoint],
        depth: u32,
        paths: &[&str],
        out: &mut Vec<(String, usize, u32)>,
    ) {
        for item in items {
            let label = item.label.trim();
            if !label.is_empty() {
                let target = item.full_path.split('#').next().unwrap_or(&item.full_path);
                let href_target = item.href.split('#').next().unwrap_or(&item.href);
                let spine_idx = paths
                    .iter()
                    .position(|p| *p == target || *p == href_target || p.ends_with(href_target))
                    .unwrap_or(0);
                out.push((label.to_string(), spine_idx, depth));
            }
            if !item.subitems.is_empty() {
                walk(&item.subitems, depth + 1, paths, out);
            }
        }
    }
    let paths: Vec<&str> = book
        .sections()
        .iter()
        .map(|s| s.full_path.as_str())
        .collect();
    let mut out = Vec::new();
    walk(book.toc(), 0, &paths, &mut out);
    if out.is_empty() {
        let fallback_title = book.metadata().title.trim().to_owned();
        let total = book.sections().len();
        for (idx, section) in book.sections().iter().enumerate() {
            let label = if total == 1 && !fallback_title.is_empty() {
                fallback_title.clone()
            } else {
                Path::new(&section.href)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Section {}", idx + 1))
            };
            out.push((label, idx, 0));
        }
    }
    out
}

fn postprocess_azw3(azw3_path: &Path, source: &Path) -> Result<(), String> {
    let fields = kindle_postprocess_fields(source);
    kindle_metadata::postprocess_converted(azw3_path, &fields, false, &[])
}

fn postprocess_mobi(mobi_path: &Path, source: &Path, book: &Book) -> Result<(), String> {
    let fields = kindle_postprocess_fields(source);
    let toc = collect_book_toc(book);
    kindle_metadata::postprocess_converted(mobi_path, &fields, true, &toc)
}

/// Ensure HTML chapters exported into EPUB declare the XHTML namespace and contain
/// no unexpanded HTML named entities (matching Calibre's `polish.check` rules).
fn normalize_epub_html_chapters(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut archive = zip::ZipArchive::new(io::Cursor::new(&bytes)).map_err(|e| e.to_string())?;
    let mut needs_fix = false;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?.into_owned();
        if entry.is_dir()
            || !matches!(
                Path::new(&name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("html" | "xhtml" | "htm")
            )
        {
            continue;
        }
        let mut text = String::new();
        if entry.read_to_string(&mut text).is_ok() && !text.contains("http://www.w3.org/1999/xhtml")
        {
            needs_fix = true;
            break;
        }
    }
    if !needs_fix {
        return Ok(bytes);
    }
    let mut out = io::Cursor::new(Vec::with_capacity(bytes.len()));
    {
        let mut writer = zip::ZipWriter::new(&mut out);
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            let is_html = !entry.is_dir()
                && matches!(
                    Path::new(&name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase)
                        .as_deref(),
                    Some("html" | "xhtml" | "htm")
                );
            if is_html {
                let mut text = String::new();
                if entry.read_to_string(&mut text).is_ok()
                    && !text.contains("http://www.w3.org/1999/xhtml")
                    && let Ok(fixed) = html_input::xhtml(&text)
                {
                    let opts = zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated);
                    writer.start_file(&name, opts).map_err(|e| e.to_string())?;
                    writer
                        .write_all(fixed.as_bytes())
                        .map_err(|e| e.to_string())?;
                    continue;
                }
            }
            drop(entry);
            let raw_entry = archive.by_index(i).map_err(|e| e.to_string())?;
            writer.raw_copy_file(raw_entry).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(out.into_inner())
}
