//! Cover edits are staged outside the library. The editor commits them through calibre.
use crate::actions::{Result, checked};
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

pub fn generate(title: &str, authors: &str, destination: &Path) -> Result<()> {
    // Pass metadata as literal arguments. This uses the same type, preferences,
    // typography and non-AI generator as calibre's Edit metadata dialog.
    const GENERATE: &str = r#"import sys
from pathlib import Path
from calibre.ebooks.covers import generate_cover
from calibre.ebooks.metadata.book.base import Metadata
from calibre.ebooks.metadata import string_to_authors
Path(sys.argv[1]).write_bytes(generate_cover(Metadata(sys.argv[2], string_to_authors(sys.argv[3]))))
"#;
    let format = ImageFormat::from_path(destination).map_err(|e| e.to_string())?;
    let stage = tempfile::NamedTempFile::new_in(destination.parent().unwrap_or(Path::new(".")))
        .map_err(|e| e.to_string())?
        .into_temp_path();
    checked(
        calibre_compat::command("calibre-debug")
            .map_err(|e| e.to_string())?
            .args(["-c", GENERATE, "--"])
            .arg(&stage)
            .arg(title)
            .arg(authors),
    )?;
    if format == ImageFormat::Jpeg {
        // generate_cover uses calibre's JPEG quality setting. Keep those original bytes.
        stage.persist(destination).map_err(|e| e.to_string())?;
        Ok(())
    } else {
        save(&load(&stage)?, destination)
    }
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
    #[ignore = "requires a matching calibre runtime"]
    fn generates_a_cover_with_calibre() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("generated.jpg");
        generate("Atlas – première édition", "Ada North", &file).unwrap();
        let (w, h) = dimensions(&file).unwrap();
        assert!(w > 200 && h > w);
    }
}
