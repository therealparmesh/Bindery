//! Extract book body text in spine order via `ebook-rs`.
use std::path::Path;

pub fn searchable_text(path: &Path) -> Result<String, String> {
    let ext = super::format(path)?;
    if ext == "cbz" {
        return Ok(String::new());
    }
    if matches!(ext.as_str(), "epub" | "kepub") {
        super::metadata::check_epub_content(path)?;
    }
    let book = super::open_ebook_rs(path, &ext)?;
    let pages: Vec<String> = book
        .get_all_sections_hydrated()
        .into_iter()
        .filter_map(|section| {
            let text = section.plain_text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
        .collect();
    Ok(pages.join("\n\n\n").replace('\u{00ad}', ""))
}
