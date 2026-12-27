//! Extract book body text in spine order via `ebook-rs`.
use std::path::Path;

pub fn searchable_text(path: &Path) -> Result<String, String> {
    let ext = super::format(path)?;
    if ext == "cbz" {
        return Ok(String::new());
    }
    let book = super::open_ebook_rs(path, &ext)?;
    let pages: Vec<_> = book
        .sections()
        .iter()
        .map(|section| section.plain_text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    Ok(pages.join("\n\n\n").replace('\u{00ad}', ""))
}
