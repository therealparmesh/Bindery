//! Obtain Kindle's cover-cache identity from public CONT metadata.
use std::{io, path::Path};
pub(super) fn cover(path: &Path) -> io::Result<Option<String>> {
    std::fs::File::open(path)?;
    Ok(calibre_formats::kfx_metadata::cover_key(path)
        .and_then(|(id, cde)| super::cover_filename(&id, &cde)))
}
