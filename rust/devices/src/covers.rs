//! Thumbnail supplied by calibre's device manager before the driver writes a book.
use image::{DynamicImage, imageops::FilterType};
use std::{fs, io, path::Path};

pub(crate) struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

pub(crate) fn flatten_alpha_white(img: &DynamicImage) -> image::RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = image::RgbImage::new(w, h);
    for (src, dst) in rgba.pixels().zip(out.pixels_mut()) {
        let a = u16::from(src[3]);
        let inv = 255 - a;
        dst.0 = [
            ((u16::from(src[0]) * a + 255 * inv + 127) / 255) as u8,
            ((u16::from(src[1]) * a + 255 * inv + 127) / 255) as u8,
            ((u16::from(src[2]) * a + 255 * inv + 127) / 255) as u8,
        ];
    }
    out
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
    let bytes = fs::read(cover)?;
    bindery_formats::cover::decode_oriented(&bytes)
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
    let jpeg = bindery_formats::cover::encode_jpeg(&img, quality).map_err(io::Error::other)?;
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
pub(crate) mod tests {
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

    /// Build a minimal JPEG with EXIF Orientation tag 274 set to `orientation`.
    pub(crate) fn jpeg_with_exif_orientation(w: u32, h: u32, orientation: u16) -> Vec<u8> {
        let img = ImageBuffer::<Rgb<u8>, _>::from_pixel(w, h, Rgb([10, 80, 200]));
        let mut raw = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut raw)
            .encode_image(&img)
            .unwrap();
        assert_eq!(&raw[..2], &[0xFF, 0xD8]);
        // Little-endian TIFF header + 1 IFD0 entry for Orientation (0x0112, SHORT, count=1).
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"Exif\0\0");
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let app1_len = (tiff.len() + 2) as u16;
        let mut out = Vec::with_capacity(raw.len() + tiff.len() + 4);
        out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        out.extend_from_slice(&app1_len.to_be_bytes());
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&raw[2..]);
        out
    }

    #[test]
    fn transparent_rgba_cover_composites_over_white_and_exif_orientation_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let cover = dir.path().join("cover.jpg");
        let book = dir.path().join("book.epub");

        // Transparent RGBA PNG saved as cover.jpg must composite over white, not black.
        let rgba = image::RgbaImage::from_pixel(40, 60, image::Rgba([0, 0, 0, 0]));
        rgba.save_with_format(&cover, image::ImageFormat::Png)
            .unwrap();
        let thumb = thumbnail(&book, None, 60, 90).unwrap().unwrap();
        let decoded = image::load_from_memory(&thumb.jpeg).unwrap().to_rgb8();
        let px = decoded.get_pixel(20, 30);
        assert!(
            px[0] >= 245 && px[1] >= 245 && px[2] >= 245,
            "expected white background, got {px:?}"
        );

        // Landscape 80x40 JPEG with EXIF Orientation 6 (90° CW) must decode upright as 40x80.
        fs::write(&cover, jpeg_with_exif_orientation(80, 40, 6)).unwrap();
        let thumb = thumbnail(&book, None, 80, 90).unwrap().unwrap();
        assert_eq!((thumb.width, thumb.height), (40, 80));
        let decoded = image::load_from_memory(&thumb.jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (40, 80));
    }
}
