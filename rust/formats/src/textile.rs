//! Convert Textile markup to the same HTML book representation used for HTML inputs.
use std::{fs, path::Path};

pub(super) fn open(path: &Path, title: &str) -> Result<ebook_rs::Book, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let (encoding, offset) = encoding_rs::Encoding::for_bom(&raw).unwrap_or_else(|| {
        let encoding = if std::str::from_utf8(&raw).is_ok() {
            encoding_rs::UTF_8
        } else {
            encoding_rs::WINDOWS_1252
        };
        (encoding, 0)
    });
    let (source, _) = encoding.decode_without_bom_handling(&raw[offset..]);
    let html = rustextile::Textile::default()
        .set_html_kind(rustextile::HtmlKind::XHTML)
        .parse(&source);
    ebook_rs::formats::parse_html(html.as_bytes(), title).map_err(|e| e.to_string())
}
