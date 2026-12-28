//! Cover edits are staged outside the library. The editor commits them with the native catalogue.
use crate::actions::Result;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::{io::Write, path::Path};

fn decoder(path: &Path) -> Result<impl ImageDecoder> {
    ImageReader::open(path)
        .and_then(|input| input.with_guessed_format())
        .map_err(|e| format!("Could not open the cover image: {e}"))?
        .into_decoder()
        .map_err(|e| format!("Could not read the cover image: {e}"))
}

pub(crate) fn load(path: &Path) -> Result<DynamicImage> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not open the cover image: {e}"))?;
    bindery_formats::cover::decode_oriented(&bytes)
        .map_err(|e| format!("Could not read the cover image: {e}"))
}

/// Load a cover image into `cache` at preview resolution, transcoding TIFF files
/// (which `rune-image` cannot decode natively) via the `image` crate.
pub(crate) fn preview_image(
    cache: &rune::ImageCache,
    path: &Path,
    max_logical_dim: f32,
    scale: f32,
) -> rune::Image {
    let is_tiff = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
        || ImageReader::open(path)
            .and_then(ImageReader::with_guessed_format)
            .ok()
            .and_then(|r| r.format())
            == Some(ImageFormat::Tiff);
    if is_tiff && let Ok(img) = load(path) {
        let max_px = (max_logical_dim * scale).ceil().max(1.0) as u32;
        let scaled = if img.width() > max_px || img.height() > max_px {
            img.resize(max_px, max_px, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let mut png = std::io::Cursor::new(Vec::new());
        if scaled.write_to(&mut png, ImageFormat::Png).is_ok() {
            return cache.load_scaled(png.into_inner(), max_logical_dim, scale);
        }
    }
    cache.file_scaled(path, max_logical_dim, scale)
}

pub(crate) fn dimensions(path: &Path) -> Result<(u32, u32)> {
    use image::metadata::Orientation::{Rotate90, Rotate90FlipH, Rotate270, Rotate270FlipH};
    let mut decoder = decoder(path)?;
    let (w, h) = decoder.dimensions();
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    Ok(
        if matches!(
            orientation,
            Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH
        ) {
            (h, w)
        } else {
            (w, h)
        },
    )
}

fn save(image: &DynamicImage, destination: &Path) -> Result<()> {
    let format = ImageFormat::from_path(destination).map_err(|e| e.to_string())?;
    let mut out = tempfile::NamedTempFile::new_in(destination.parent().unwrap_or(Path::new(".")))
        .map_err(|e| e.to_string())?;
    if format == ImageFormat::Jpeg {
        let jpeg = bindery_formats::cover::encode_jpeg(image, 90)?;
        out.write_all(&jpeg).map_err(|e| e.to_string())?;
    } else {
        image
            .write_to(out.as_file_mut(), format)
            .map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;
    out.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

/// Decode cover bytes with EXIF orientation applied and write an alpha-safe JPEG atomically.
pub(crate) fn save_bytes_as_jpeg(bytes: &[u8], destination: &Path) -> Result<()> {
    let image = bindery_formats::cover::decode_oriented(bytes)?;
    save(&image, destination)
}

pub(crate) fn rotate(source: &Path, destination: &Path, clockwise: bool) -> Result<()> {
    let image = load(source)?;
    save(
        &if clockwise {
            image.rotate90()
        } else {
            image.rotate270()
        },
        destination,
    )
}

pub(crate) fn crop(
    source: &Path,
    destination: &Path,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<()> {
    let image = load(source)?;
    if width == 0
        || height == 0
        || x.checked_add(width).is_none_or(|end| end > image.width())
        || y.checked_add(height).is_none_or(|end| end > image.height())
    {
        return Err("The crop rectangle must lie within the cover image.".into());
    }
    save(&image.crop_imm(x, y, width, height), destination)
}

/// Automatically trim uniform or near-uniform outer margins from a cover image.
pub(crate) fn trim(source: &Path, destination: &Path) -> Result<bool> {
    let image = load(source)?;
    let Some(trimmed) = bindery_formats::cover::trim(&image) else {
        return Ok(false);
    };
    save(&trimmed, destination)?;
    Ok(true)
}

pub(crate) fn generate(title: &str, authors: &str, destination: &Path) -> Result<()> {
    let image = bindery_formats::cover::generate(title, authors)?;
    save(&DynamicImage::ImageRgb8(image), destination)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;
    use std::fs;
    #[test]
    fn crop_and_rotate_cover() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("art.png");
        let dest = dir.path().join("edit.png");
        let picture = image::RgbImage::from_fn(3, 2, |x, y| image::Rgb([x as u8, y as u8, 128]));
        picture.save(&src).unwrap();
        rotate(&src, &dest, true).unwrap();
        assert_eq!(dimensions(&dest).unwrap(), (2, 3));
        assert_eq!(load(&dest).unwrap().get_pixel(0, 0).0, [0, 1, 128, 255]);
        crop(&dest, &dest, 0, 1, 2, 1).unwrap();
        assert_eq!(dimensions(&dest).unwrap(), (2, 1));
        let previous = fs::read(&dest).unwrap();
        assert!(crop(&src, &dest, u32::MAX, 0, 1, 1).is_err());
        assert_eq!(fs::read(dest).unwrap(), previous);
    }

    #[test]
    fn trims_uniform_borders_and_keeps_solid_images() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("bordered.png");
        let out = dir.path().join("trimmed.png");
        let mut img = image::RgbImage::from_pixel(40, 50, image::Rgb([250, 250, 250]));
        for y in 6..44 {
            for x in 5..35 {
                img.put_pixel(x, y, image::Rgb([30, 80, 140]));
            }
        }
        img.save(&src).unwrap();
        assert!(trim(&src, &out).unwrap());
        assert_eq!(dimensions(&out).unwrap(), (30, 38));

        let solid = dir.path().join("solid.png");
        let solid_out = dir.path().join("solid_out.png");
        image::RgbImage::from_pixel(12, 16, image::Rgb([20, 20, 20]))
            .save(&solid)
            .unwrap();
        assert!(!trim(&solid, &solid_out).unwrap());
        assert!(!solid_out.exists());
    }

    #[test]
    fn generates_a_native_cover() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generated.jpg");
        generate("Atlas – première édition", "Ada North", &file).unwrap();
        let (w, h) = dimensions(&file).unwrap();
        assert_eq!((w, h), (1200, 1600));
    }

    #[test]
    fn save_bytes_as_jpeg_composites_transparency_over_white() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("staged.jpg");
        let rgba = image::RgbaImage::from_fn(20, 20, |x, _| {
            if x < 10 {
                image::Rgba([0, 0, 0, 0])
            } else {
                image::Rgba([20, 80, 160, 255])
            }
        });
        let mut png = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        save_bytes_as_jpeg(png.get_ref(), &dest).unwrap();
        let decoded = load(&dest).unwrap().to_rgb8();
        let bg = decoded.get_pixel(2, 10).0;
        assert!(
            bg[0] > 240 && bg[1] > 240 && bg[2] > 240,
            "transparent PNG pixels must composite over white, got {bg:?}"
        );
    }
}
