//! Cover edits are staged outside the library. The editor commits them with the native catalogue.
use crate::actions::Result;
use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader,
    codecs::jpeg::JpegEncoder,
};
use std::{io::Write, path::Path};

fn decoder(path: &Path) -> Result<impl ImageDecoder> {
    ImageReader::open(path)
        .and_then(|input| input.with_guessed_format())
        .map_err(|e| format!("Could not open the cover image: {e}"))?
        .into_decoder()
        .map_err(|e| format!("Could not read the cover image: {e}"))
}

fn load(path: &Path) -> Result<DynamicImage> {
    let mut decoder = decoder(path)?;
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub fn dimensions(path: &Path) -> Result<(u32, u32)> {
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
        let mut rgb = image.to_rgb8();
        if image.color().has_alpha() {
            for (pixel, (_, _, rgba)) in rgb.pixels_mut().zip(image.pixels()) {
                let alpha = u16::from(rgba.0[3]);
                for (channel, src) in pixel.0.iter_mut().zip(rgba.0) {
                    *channel = ((u16::from(src) * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
                }
            }
        }
        JpegEncoder::new_with_quality(out.as_file_mut(), 90)
            .encode_image(&rgb)
            .map_err(|e| e.to_string())?;
    } else {
        image
            .write_to(out.as_file_mut(), format)
            .map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;
    out.persist(destination).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn rotate(source: &Path, destination: &Path, clockwise: bool) -> Result<()> {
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

pub fn crop(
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

/// Automatically trim uniform or near-uniform borders from a cover image,
/// matching calibre's `trim_image` behavior.
pub fn trim(source: &Path, destination: &Path) -> Result<()> {
    let image = load(source)?;
    let rgb = image.to_rgb8();
    let (w, h) = rgb.dimensions();
    if w < 3 || h < 3 {
        return save(&image, destination);
    }
    // Use the median/corner background color (top-left pixel, matching ImageMagick/calibre trim).
    let bg = rgb.get_pixel(0, 0).0;
    let similar = |px: [u8; 3]| -> bool {
        px[0].abs_diff(bg[0]) <= 18 && px[1].abs_diff(bg[1]) <= 18 && px[2].abs_diff(bg[2]) <= 18
    };

    let mut top = 0u32;
    while top < h && (0..w).all(|x| similar(rgb.get_pixel(x, top).0)) {
        top += 1;
    }
    if top == h {
        // Entire image is uniform — preserve original rather than producing a 0×0 image.
        return save(&image, destination);
    }
    let mut bottom = h - 1;
    while bottom > top && (0..w).all(|x| similar(rgb.get_pixel(x, bottom).0)) {
        bottom -= 1;
    }
    let mut left = 0u32;
    while left < w && (top..=bottom).all(|y| similar(rgb.get_pixel(left, y).0)) {
        left += 1;
    }
    let mut right = w - 1;
    while right > left && (top..=bottom).all(|y| similar(rgb.get_pixel(right, y).0)) {
        right -= 1;
    }

    let nw = right - left + 1;
    let nh = bottom - top + 1;
    save(&image.crop_imm(left, top, nw, nh), destination)
}

pub fn generate(title: &str, authors: &str, destination: &Path) -> Result<()> {
    let image = calibre_formats::cover::generate(title, authors)?;
    save(&DynamicImage::ImageRgb8(image), destination)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        trim(&src, &out).unwrap();
        assert_eq!(dimensions(&out).unwrap(), (30, 38));

        let solid = dir.path().join("solid.png");
        let solid_out = dir.path().join("solid_out.png");
        image::RgbImage::from_pixel(12, 16, image::Rgb([20, 20, 20]))
            .save(&solid)
            .unwrap();
        trim(&solid, &solid_out).unwrap();
        assert_eq!(dimensions(&solid_out).unwrap(), (12, 16));
    }

    #[test]
    fn generates_a_native_cover() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generated.jpg");
        generate("Atlas – première édition", "Ada North", &file).unwrap();
        let (w, h) = dimensions(&file).unwrap();
        assert_eq!((w, h), (1200, 1600));
    }
}
