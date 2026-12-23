//! Thumbnail supplied by calibre's device manager before the driver writes a book.
use image::{DynamicImage, ImageReader, codecs::jpeg::JpegEncoder, imageops::FilterType};
use std::{fs, io, path::Path};

pub(crate) struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

pub(crate) fn fit_image(
    book: &Path,
    max_width: u32,
    max_height: u32,
) -> io::Result<Option<DynamicImage>> {
    let Some(dir) = book.parent() else {
        return Ok(None);
    };
    let max_width = max_width.clamp(1, 2048);
    let max_height = max_height.clamp(1, 2048);
    Ok(open_cover(dir)?.map(|img| {
        if img.width() > max_width || img.height() > max_height {
            img.resize(max_width, max_height, FilterType::Lanczos3)
        } else {
            img
        }
    }))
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
    thumbnail_from_dir(dir, width, height, quality)
}

fn open_cover(dir: &Path) -> io::Result<Option<DynamicImage>> {
    let cover = dir.join("cover.jpg");
    let attr = match fs::symlink_metadata(&cover) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !attr.file_type().is_file() {
        return Ok(None);
    }
    ImageReader::open(cover)?
        .with_guessed_format()?
        .decode()
        .map(Some)
        .map_err(io::Error::other)
}

fn thumbnail_from_dir(
    dir: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Option<Thumbnail>> {
    open_cover(dir)?
        .map(|img| encode_thumbnail(img, width, height, quality))
        .transpose()
}

/// The device manager supplies generated artwork for a missing library cover.
/// A broken cover must not prevent a reader from connecting.
pub(crate) fn library_thumbnail(
    dir: &Path,
    title: &str,
    authors: &str,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> Option<Thumbnail> {
    match thumbnail_from_dir(dir, width, height, quality).ok()? {
        Some(thumb) => Some(thumb),
        None => {
            let image = bindery_formats::cover::generate(title, authors).ok()?;
            encode_thumbnail(image.into(), width, height, quality).ok()
        }
    }
}

fn resize_image(img: DynamicImage, width: Option<u32>, height: u32) -> DynamicImage {
    let height = height.clamp(1, 2048);
    match width {
        Some(width) => img.resize_exact(width.clamp(1, 2048), height, FilterType::Lanczos3),
        None if img.width().max(img.height()) > height => {
            img.resize(height, height, FilterType::Lanczos3)
        }
        None => img,
    }
}

fn encode_jpeg(img: DynamicImage, quality: u8) -> io::Result<Thumbnail> {
    let (width, height) = (img.width(), img.height());
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, quality)
        .encode_image(&DynamicImage::ImageRgb8(img.to_rgb8()))
        .map_err(io::Error::other)?;
    Ok(Thumbnail {
        width,
        height,
        jpeg,
    })
}

fn encode_thumbnail(
    img: DynamicImage,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Thumbnail> {
    encode_jpeg(resize_image(img, width, height), quality)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb};

    #[test]
    fn thumbnail_with_explicit_width_uses_exact_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let cover = dir.path().join("cover.jpg");
        let img = ImageBuffer::<Rgb<u8>, _>::from_pixel(400, 400, Rgb([10, 20, 30]));
        img.save(&cover).unwrap();
        let book = dir.path().join("book.epub");
        let thumb = thumbnail(&book, Some(120), 200, 80).unwrap().unwrap();
        assert_eq!((thumb.width, thumb.height), (120, 200));
        assert!(!thumb.jpeg.is_empty());
    }

    #[test]
    fn thumbnail_without_width_preserves_aspect_ratio() {
        let dir = tempfile::tempdir().unwrap();
        let cover = dir.path().join("cover.jpg");
        let img = ImageBuffer::<Rgb<u8>, _>::from_pixel(400, 800, Rgb([10, 20, 30]));
        img.save(&cover).unwrap();
        let book = dir.path().join("book.epub");
        let thumb = thumbnail(&book, None, 400, 80).unwrap().unwrap();
        assert_eq!((thumb.width, thumb.height), (200, 400));
        assert!(!thumb.jpeg.is_empty());
    }
}
