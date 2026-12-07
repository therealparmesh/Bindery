//! Native conversion and metadata APIs powered by `ebook-rs`.
#![forbid(unsafe_code)]

pub mod cover;
pub mod kfx_metadata;
pub mod languages;

pub use ebook_rs;
/// Read Kindle device-side metadata using the same native Ion decoder.
pub use ebook_rs::kfx::ion as kfx_ion;
/// XML document parser shared by ebook packages and device catalogues.
pub use roxmltree as xml;

mod docx_metadata;
mod edit;
mod fb2_metadata;
mod kindle_metadata;
mod kobo_css;
mod metadata;
mod odt_metadata;
mod pdb_metadata;
mod pdf_metadata;
mod rtf_metadata;
mod search_text;

pub use edit::{edit_epub, split_authors, split_identifier_pairs};
pub use kindle_metadata::page_text::mobi_page_text;
pub use kobo_css::kobo_css_overrides;
pub use metadata::{BookMetadata, epub_has_encrypted_content, read_metadata, read_opf_metadata};
pub use search_text::searchable_text;

use ebook_rs::{
    Book, ConversionOptions, RegexReplaceTransform, SmartTypographyTransform,
    StripEmptyParagraphsTransform, TransformPipeline,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

/// Decode an ebook XML resource using its BOM and encoding declaration.
pub fn decode_xml_text(bytes: &[u8], name: &str) -> Result<String, String> {
    metadata::decode_xml(bytes, name).map(|(text, _)| text)
}

/// All input formats supported natively by `ebook-rs`.
pub const INPUT_FORMATS: &[&str] = &[
    "adoc", "asciidoc", "azw", "azw3", "azw4", "cbz", "docx", "epub", "fb2", "htm", "html",
    "htmlz", "kepub", "kfx", "latex", "lit", "markdown", "md", "mobi", "odt", "oeb", "oebzip",
    "opf", "org", "pdb", "pdf", "pmlz", "pobi", "pptx", "prc", "rb", "rst", "rtf", "tcr", "tex",
    "txt", "txtz", "typ", "typst", "xhtml", "zip",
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
    pub optimize_epub: bool,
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
    Ok((input, output))
}

fn ebook_rs_export_format(output: &str) -> &str {
    if output == "oebzip" { "oeb" } else { output }
}

fn destination_parent(destination: &Path) -> &Path {
    destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = tempfile::NamedTempFile::new_in(destination_parent(destination))
        .map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

fn export_oeb_atomic(book: &Book, destination: &Path) -> Result<(), String> {
    let dir = tempfile::tempdir_in(destination_parent(destination)).map_err(|e| e.to_string())?;
    let staged = dir.path().join("book");
    book.export_oeb_dir(&staged).map_err(|e| e.to_string())?;
    if destination.exists() {
        fs::remove_dir_all(destination).map_err(|e| e.to_string())?;
    }
    fs::rename(staged, destination).map_err(|e| format!("Could not save OEB directory: {e}"))?;
    Ok(())
}

/// Convert Python-style regex replacement syntax (`\1`, `\g<1>`, `\g<name>`, literal `$`)
/// into Rust `regex` crate replacement syntax (`${1}`, `${name}`, `$$`).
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
                        if !name.is_empty() {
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

/// Apply ordered regex search/replace pairs (supporting Python `\1`/`\g<name>` backreferences
/// and literal `$` characters) to an HTML fragment.
pub fn apply_search_replace(html: &str, pairs: &[(String, String)]) -> Result<String, String> {
    let mut current = html.to_owned();
    for (pattern, replacement) in pairs {
        if pattern.is_empty() {
            continue;
        }
        let re = regex::Regex::new(pattern)
            .map_err(|e| format!("Invalid search/replace regex {pattern:?}: {e}"))?;
        let rust_rep = python_replacement_to_rust(replacement);
        current = re.replace_all(&current, rust_rep.as_str()).into_owned();
    }
    Ok(current)
}

/// Convert to a sibling temporary file and replace the destination only after
/// the entire book has been encoded and flushed.
pub fn convert(source: &Path, destination: &Path) -> Result<(), String> {
    let (input, output) = validate_conversion_formats(source, destination)?;
    if input != output && matches!(input.as_str(), "epub" | "kepub") {
        metadata::check_epub_content(source)?;
    }
    if input == output && output != "oeb" {
        let mut tmp = tempfile::NamedTempFile::new_in(destination_parent(destination))
            .map_err(|e| e.to_string())?;
        io::copy(
            &mut fs::File::open(source).map_err(|e| e.to_string())?,
            tmp.as_file_mut(),
        )
        .map_err(|e| e.to_string())?;
        tmp.flush().map_err(|e| e.to_string())?;
        tmp.persist(destination).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let book =
        Book::from_file(source).map_err(|e| format!("Could not open {}: {e}", source.display()))?;
    if output == "oeb" {
        return export_oeb_atomic(&book, destination);
    }
    let bytes = book
        .export_format_bytes(ebook_rs_export_format(output))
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
    let mut book =
        Book::from_file(source).map_err(|e| format!("Could not open {}: {e}", source.display()))?;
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
    if !pipeline.is_empty() {
        pipeline.run(&mut book).map_err(|e| e.to_string())?;
    }
    let conv_opts = ConversionOptions {
        title: opts.title.clone(),
        author: opts.author.clone(),
        cover_image: opts.cover_image.clone(),
        extra_css: opts.extra_css.clone(),
        optimize_epub: opts.optimize_epub,
        ..ConversionOptions::default()
    };
    if output == "oeb" {
        let has_overrides = conv_opts.title.is_some()
            || conv_opts.author.is_some()
            || conv_opts.cover_image.is_some()
            || conv_opts.extra_css.is_some();
        if has_overrides {
            let staged_epub = book
                .export_format_bytes_with_options("epub", &conv_opts)
                .map_err(|e| e.to_string())?;
            let updated = Book::from_bytes(&staged_epub).map_err(|e| e.to_string())?;
            return export_oeb_atomic(&updated, destination);
        }
        return export_oeb_atomic(&book, destination);
    }
    let bytes = book
        .export_format_bytes_with_options(ebook_rs_export_format(output), &conv_opts)
        .map_err(|e| e.to_string())?;
    write_atomic(destination, &bytes)
}

/// Convert an EPUB to Kobo KEPUB via `ebook-rs` and write atomically.
pub fn kepubify_epub(source: &Path, destination: &Path) -> Result<(), String> {
    metadata::check_epub_content(source)?;
    let book =
        Book::from_file(source).map_err(|e| format!("Could not open {}: {e}", source.display()))?;
    let bytes = book.export_kepub_bytes().map_err(|e| e.to_string())?;
    write_atomic(destination, &bytes)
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
            let filtered: Vec<String> = edit::split_identifier_pairs(&ids)?
                .into_iter()
                .filter(|(key, val)| {
                    !val.is_empty()
                        && (key == "isbn"
                            || (!for_device
                                && matches!(key.as_str(), "mobi-asin" | "asin" | "amazon")))
                })
                .map(|(key, val)| format!("{key}:{val}"))
                .collect();
            if filtered.is_empty() && for_device {
                fields.remove("identifiers");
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
    fields: &BTreeMap<String, String>,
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
