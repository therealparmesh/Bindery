//! Match cover artwork independently of retailer, file encoding and pixel dimensions.
use crate::{Edition, Sources, plan::STORES};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, imageops::FilterType};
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
        let (w, h) = decoder.dimensions();
        let aspect = w as f64 / h as f64;
        if u64::from(w) * u64::from(h) > 24_000_000
            || w.min(h) >= 600 && !(0.38..=1.05).contains(&aspect)
        {
            return Err(Rejected::Oversize);
        }
        if w < 70 || h < 100 || !(0.38..=1.05).contains(&aspect) {
            return Err(Rejected::Invalid);
        }
        let orientation = decoder.orientation().ok();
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
pub fn choose<S: Sources>(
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
        for url in &r.covers {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let data = match sources.download(url, 12_000_000) {
                Ok(d) => d,
                Err(e) => {
                    notes.push(format!("{} cover unavailable ({e})", r.source));
                    continue;
                }
            };
            if r.source == "Google Books"
                && matches!(
                    format!("{:x}", md5::compute(&data)).as_str(),
                    "0de4383ebad0adad5eeb8975cd796657" | "a64fa89d7ebc97075c1d363fc5fea71f"
                )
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
                usize::MAX - STORES.iter().position(|v| s == v).unwrap_or(3),
                u64::from(p.width) * u64::from(p.height),
            )
        })
        .map(|(_, p)| p.data)
}
