//! Match cover artwork independently of retailer, file encoding and pixel dimensions.
use crate::{Edition, Sources, plan::STORES};
use image::{
    DynamicImage, ImageDecoder, ImageReader, RgbImage, imageops::FilterType, metadata::Orientation,
};
use std::{
    io::Cursor,
    sync::atomic::{AtomicBool, Ordering},
};

struct Picture {
    width: u32,
    height: u32,
    thumb: RgbImage,
    edges: f64,
    data: Vec<u8>,
}
enum Rejected {
    Oversize,
    Invalid,
}
impl Picture {
    fn open(data: Vec<u8>) -> Result<Self, Rejected> {
        let reader = ImageReader::new(Cursor::new(&data))
            .with_guessed_format()
            .map_err(|_| Rejected::Invalid)?;
        let mut decoder = reader.into_decoder().map_err(|_| Rejected::Invalid)?;
        let orientation = decoder.orientation().ok();
        let (raw_w, raw_h) = decoder.dimensions();
        let (w, h) = if matches!(
            orientation,
            Some(
                Orientation::Rotate90
                    | Orientation::Rotate270
                    | Orientation::Rotate90FlipH
                    | Orientation::Rotate270FlipH
            )
        ) {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        if w == 0 || h == 0 {
            return Err(Rejected::Invalid);
        }
        let aspect = w as f64 / h as f64;
        if u64::from(w) * u64::from(h) > 24_000_000
            || w.min(h) >= 600 && !(0.38..=1.05).contains(&aspect)
        {
            return Err(Rejected::Oversize);
        }
        if w < 70 || h < 100 || !(0.38..=1.05).contains(&aspect) {
            return Err(Rejected::Invalid);
        }
        let mut rgb = DynamicImage::from_decoder(decoder).map_err(|_| Rejected::Invalid)?;
        if let Some(o) = orientation {
            rgb.apply_orientation(o);
        }
        let rgb = rgb.into_rgb8();
        let (width, height) = rgb.dimensions();
        let thumb = image::imageops::resize(&rgb, 32, 48, FilterType::Lanczos3);
        let mut sum = [0.; 3];
        let mut squares = [0.; 3];
        for p in thumb.pixels() {
            for i in 0..3 {
                let c = f64::from(p[i]);
                sum[i] += c;
                squares[i] += c * c;
            }
        }
        let n = f64::from(32 * 48);
        if (0..3).all(|i| (squares[i] / n - (sum[i] / n).powi(2)).max(0.).sqrt() < 10.) {
            return Err(Rejected::Invalid);
        }
        // Pillow converts RGB to BT.601 luminance before the FIND_EDGES convolution.
        let grey = image::GrayImage::from_fn(width, height, |x, y| {
            let p = rgb.get_pixel(x, y);
            image::Luma([((u32::from(p[0]) * 299
                + u32::from(p[1]) * 587
                + u32::from(p[2]) * 114
                + 500)
                / 1000) as u8])
        });
        let sample = image::imageops::resize(&grey, 192, 288, FilterType::Lanczos3);
        let mut edge_sum = 0u64;
        for y in 2..286 {
            for x in 2..190 {
                let mut edge = 9 * i32::from(sample.get_pixel(x, y)[0]);
                for row in y - 1..=y + 1 {
                    for col in x - 1..=x + 1 {
                        edge -= i32::from(sample.get_pixel(col, row)[0]);
                    }
                }
                edge_sum += edge.clamp(0, 255) as u64;
            }
        }
        Ok(Self {
            width,
            height,
            thumb,
            edges: edge_sum as f64 / (188. * 284.),
            data,
        })
    }
    fn good(&self) -> bool {
        self.width >= 600 && self.height >= 800 && self.edges >= 7.
    }
    fn matches(&self, other: &Self) -> bool {
        if (self.width as f64 / self.height as f64 - other.width as f64 / other.height as f64).abs()
            >= 0.075
        {
            return false;
        }
        let sum = self
            .thumb
            .as_raw()
            .iter()
            .zip(other.thumb.as_raw())
            .map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2))
            .sum::<f64>();
        (sum / (32. * 48. * 3.)).sqrt() < 22.
    }
}
pub(crate) fn choose<S: Sources>(
    current: Vec<u8>,
    embedded: Vec<u8>,
    rows: &[Edition],
    stop: &AtomicBool,
    notes: &mut Vec<String>,
    sources: &mut S,
) -> Option<Vec<u8>> {
    let old = match Picture::open(current) {
        Ok(p) => Some(p),
        Err(Rejected::Oversize) => {
            notes.push("Existing cover exceeds comparison limits; kept it".into());
            return None;
        }
        Err(_) => None,
    };
    let inside = Picture::open(embedded).ok();
    let mut options = vec![];
    for r in rows {
        for url in r.cover_urls() {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let data = match sources.download(&url, 12_000_000) {
                Ok(d) => d,
                Err(e) => {
                    notes.push(format!("{} cover unavailable ({e})", r.source));
                    continue;
                }
            };
            if r.source == "Google Books" && !bindery_providers::repair::usable_google_cover(&data)
            {
                continue;
            }
            let Ok(p) = Picture::open(data) else { continue };
            if p.width < 240 || p.height < 350 {
                continue;
            }
            if old.as_ref().is_some_and(|o| o.good() && o.matches(&p)) {
                return None;
            }
            options.push((r.source.as_str(), p));
        }
    }
    if options.is_empty() {
        notes.push("No verified replacement cover available".into());
        return None;
    }
    for r in [old.as_ref(), inside.as_ref()].into_iter().flatten() {
        if options.iter().any(|(_, p)| r.matches(p)) {
            options.retain(|(_, p)| r.matches(p));
            break;
        }
    }
    let first = &options[0].1;
    if options.iter().any(|(_, p)| !first.matches(p)) {
        notes.push("Cover artwork differs across listings".into());
        return None;
    }
    if let Some(o) = old.as_ref().filter(|o| o.matches(first)) {
        options
            .retain(|(_, p)| p.width > o.width && p.height > o.height && p.edges >= o.edges * 0.85);
    } else if old.is_some() || inside.as_ref().is_some_and(|p| !p.matches(first)) {
        let corroborated = inside.as_ref().is_some_and(|p| p.matches(first))
            || options.iter().any(|(s, _)| *s != options[0].0);
        options.retain(|(_, p)| p.good());
        if !corroborated || options.is_empty() {
            notes.push("Existing artwork differs; replacement unconfirmed".into());
            return None;
        }
    }
    options
        .into_iter()
        .max_by_key(|(s, p)| {
            (
                p.good(),
                u64::from(p.width) * u64::from(p.height),
                p.edges.to_bits(),
                std::cmp::Reverse(STORES.iter().position(|v| s == v).unwrap_or(STORES.len())),
            )
        })
        .map(|(_, p)| p.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb};

    fn jpeg_with_exif_orientation(width: u32, height: u32, orientation: Option<u16>) -> Vec<u8> {
        let pixels = RgbImage::from_fn(width, height, |x, y| {
            Rgb([
                ((x * 7 + y * 3) % 256) as u8,
                ((x * 5 + y * 11) % 256) as u8,
                ((x * 13 + y * 2) % 256) as u8,
            ])
        });
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(pixels)
            .write_to(&mut buf, ImageFormat::Jpeg)
            .unwrap();
        let jpeg = buf.into_inner();
        let Some(tag_val) = orientation else {
            return jpeg;
        };
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        // Build a minimal big-endian EXIF APP1 segment with Orientation tag (0x0112).
        let mut exif = Vec::new();
        exif.extend_from_slice(b"Exif\0\0");
        exif.extend_from_slice(b"MM"); // big-endian TIFF
        exif.extend_from_slice(&42u16.to_be_bytes());
        exif.extend_from_slice(&8u32.to_be_bytes()); // IFD0 offset
        exif.extend_from_slice(&1u16.to_be_bytes()); // 1 entry
        exif.extend_from_slice(&0x0112u16.to_be_bytes()); // Orientation
        exif.extend_from_slice(&3u16.to_be_bytes()); // SHORT
        exif.extend_from_slice(&1u32.to_be_bytes()); // count = 1
        exif.extend_from_slice(&tag_val.to_be_bytes());
        exif.extend_from_slice(&0u16.to_be_bytes()); // padding
        exif.extend_from_slice(&0u32.to_be_bytes()); // next IFD = 0

        let mut out = Vec::with_capacity(jpeg.len() + exif.len() + 4);
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn exif_rotated_portrait_cover_is_not_rejected_as_oversize() {
        // Raw 900x600 (landscape aspect 1.5, min >= 600) with no EXIF rotation is rejected as Oversize.
        let unrotated = jpeg_with_exif_orientation(900, 600, None);
        assert!(matches!(Picture::open(unrotated), Err(Rejected::Oversize)));

        // Same raw 900x600 pixels with EXIF Rotate90 (6) or Rotate270 (8) is a valid 600x900 portrait cover.
        for orientation in [6u16, 8u16] {
            let rotated = jpeg_with_exif_orientation(900, 600, Some(orientation));
            let pic = Picture::open(rotated).unwrap_or_else(|_| {
                panic!("EXIF orientation {orientation} portrait cover should be accepted")
            });
            assert_eq!((pic.width, pic.height), (600, 900));
        }
    }
}
