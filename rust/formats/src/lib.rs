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
pub use edit::{edit_epub, split_authors};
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
        "snb" => return snb::decode(&fs::read(path).map_err(|e| e.to_string())?),
        "docx" | "docm" => return word::input::open(path),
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
        && matches!(output.as_str(), "epub" | "azw3")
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
    } else if output == "kepub" {
        return convert_kepub(source, destination, &KepubOptions::default());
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
    } else {
        let mut book = open_book(source, &input)?;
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
            _ => book
                .export_format_bytes(&output)
                .map_err(|e| e.to_string())?,
        };
        tmp.write_all(&bytes).map_err(|e| e.to_string())?;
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
