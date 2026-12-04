//! Thumbnail supplied by calibre's device manager before the driver writes a book.
use image::{DynamicImage, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType};
use std::{fs, io, path::Path};

pub(crate) struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

pub(crate) fn thumbnail(
    book: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Option<Thumbnail>> {
    let Some(dir) = book.parent() else {
        return Ok(None);
    };
    let cover = dir.join("cover.jpg");
    let attr = match fs::symlink_metadata(&cover) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !attr.file_type().is_file() {
        return Ok(None);
    }
    let mut img = ImageReader::open(cover)?
        .with_guessed_format()?
        .decode()
        .map_err(io::Error::other)?;
    let height = height.clamp(1, 2048);
    img = match width {
        Some(width) => img.resize_exact(width.clamp(1, 2048), height, FilterType::Lanczos3),
        None if img.width().max(img.height()) > height => {
            img.resize(height, height, FilterType::Lanczos3)
        }
        None => img,
    };
    let (width, height) = (img.width(), img.height());
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode_image(&DynamicImage::ImageRgb8(img.to_rgb8()))
        .map_err(io::Error::other)?;
    Ok(Some(Thumbnail {
        width,
        height,
        jpeg,
    }))
}
