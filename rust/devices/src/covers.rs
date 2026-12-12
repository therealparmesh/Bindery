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
    thumbnail_from_dir(dir, width, height, quality)
}

pub(crate) fn thumbnail_from_dir(
    dir: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Option<Thumbnail>> {
    render_thumbnail(dir, width, height, quality, false)
}

pub(crate) fn thumbnail_fit(
    book: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Option<Thumbnail>> {
    let Some(dir) = book.parent() else {
        return Ok(None);
    };
    thumbnail_fit_from_dir(dir, width, height, quality)
}

pub(crate) fn thumbnail_fit_from_dir(
    dir: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
) -> io::Result<Option<Thumbnail>> {
    render_thumbnail(dir, width, height, quality, true)
}

fn render_thumbnail(
    dir: &Path,
    width: Option<u32>,
    height: u32,
    quality: u8,
    preserve_aspect: bool,
) -> io::Result<Option<Thumbnail>> {
    let cover = dir.join("cover.jpg");
    let attr = match fs::symlink_metadata(&cover) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !attr.file_type().is_file() {
        return Ok(None);
    }
    let img = ImageReader::open(cover)?
        .with_guessed_format()?
        .decode()
        .map_err(io::Error::other)?;
    encode_thumbnail(img, width, height, quality, preserve_aspect).map(Some)
}

pub(crate) fn encode_thumbnail(
    mut img: DynamicImage,
    width: Option<u32>,
    height: u32,
    quality: u8,
    preserve_aspect: bool,
) -> io::Result<Thumbnail> {
    let height = height.clamp(1, 2048);
    img = if preserve_aspect {
        let max_w = width.map(|w| w.clamp(1, 2048)).unwrap_or(height);
        if img.width() > max_w || img.height() > height {
            img.resize(max_w, height, FilterType::Lanczos3)
        } else {
            img
        }
    } else {
        match width {
            Some(width) => img.resize_exact(width.clamp(1, 2048), height, FilterType::Lanczos3),
            None if img.width().max(img.height()) > height => {
                img.resize(height, height, FilterType::Lanczos3)
            }
            None => img,
        }
    };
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
    fn thumbnail_fit_preserves_aspect_ratio_within_bounding_box() {
        let dir = tempfile::tempdir().unwrap();
        let cover = dir.path().join("cover.jpg");
        let img = ImageBuffer::<Rgb<u8>, _>::from_pixel(400, 800, Rgb([10, 20, 30]));
        img.save(&cover).unwrap();
        let book = dir.path().join("book.epub");
        let thumb = thumbnail_fit(&book, Some(300), 400, 80).unwrap().unwrap();
        assert_eq!((thumb.width, thumb.height), (200, 400));
        assert!(!thumb.jpeg.is_empty());
    }
}
