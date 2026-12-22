//! Raster cover rendering with Unicode shaping, line wrapping and font fallback.
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use image::{Rgb, RgbImage};
use std::sync::{LazyLock, Mutex};

static FONTS: LazyLock<Mutex<FontSystem>> = LazyLock::new(|| {
    let mut fs = FontSystem::new();
    fs.db_mut()
        .load_font_data(include_bytes!("../assets/Inter-Regular.ttf").to_vec());
    Mutex::new(fs)
});

/// Crop near-uniform margins using the top-left pixel as the reference.
/// Return None when there is no meaningful crop, so callers can avoid rewriting the cover.
pub fn trim(img: &image::DynamicImage) -> Option<image::DynamicImage> {
    use image::GenericImageView;
    let (w, h) = img.dimensions();
    if w < 3 || h < 3 {
        return None;
    }
    let bg = img.get_pixel(0, 0).0;
    let similar = |x, y| {
        let px = img.get_pixel(x, y).0;
        (bg[3] <= 18 && px[3] <= 18)
            || (px[0].abs_diff(bg[0]) <= 18
                && px[1].abs_diff(bg[1]) <= 18
                && px[2].abs_diff(bg[2]) <= 18
                && px[3].abs_diff(bg[3]) <= 18)
    };
    let mut top = 0u32;
    while top < h && (0..w).all(|x| similar(x, top)) {
        top += 1;
    }
    if top == h {
        return None;
    }
    let mut bottom = h - 1;
    while bottom > top && (0..w).all(|x| similar(x, bottom)) {
        bottom -= 1;
    }
    let mut left = 0u32;
    while left < w && (top..=bottom).all(|y| similar(left, y)) {
        left += 1;
    }
    let mut right = w - 1;
    while right > left && (top..=bottom).all(|y| similar(right, y)) {
        right -= 1;
    }
    let nw = right - left + 1;
    let nh = bottom - top + 1;
    if nw == w && nh == h {
        return None;
    }
    Some(img.crop_imm(left, top, nw, nh))
}

fn draw_text(
    image: &mut RgbImage,
    fonts: &mut FontSystem,
    text: &str,
    top: u32,
    limit: u32,
    mut size: f32,
    ink: Color,
) {
    if text.trim().is_empty() {
        return;
    }
    let mut buffer = Buffer::new(fonts, Metrics::new(size, size * 1.25));
    buffer.set_size(Some(996.), None);
    buffer.set_wrap(Wrap::WordOrGlyph);
    let attrs = Attrs::new().family(Family::Name("Inter"));
    buffer.set_text(text.trim(), &attrs, Shaping::Advanced, Some(Align::Center));
    let mut height;
    loop {
        buffer.shape_until_scroll(fonts, false);
        height = buffer.layout_runs().map(|r| r.line_height).sum::<f32>();
        if height <= limit as f32 || size <= 16.0 {
            break;
        }
        size = (size * 0.88).max(16.);
        buffer.set_metrics(Metrics::new(size, size * 1.25));
    }
    let y0 = top as i32 + ((limit as f32 - height).max(0.) / 2.).round() as i32;
    buffer.draw(fonts, &mut SwashCache::new(), ink, |x, y, w, h, color| {
        for row in 0..h {
            let yy = y0 + y + row as i32;
            if yy < top as i32 || yy >= (top + limit) as i32 {
                continue;
            }
            for col in 0..w {
                let xx = 102 + x + col as i32;
                if xx < 0 || xx >= image.width() as i32 {
                    continue;
                }
                let alpha = u16::from(color.a());
                let px = image.get_pixel_mut(xx as u32, yy as u32);
                for (dst, src) in px.0.iter_mut().zip([color.r(), color.g(), color.b()]) {
                    *dst = ((u16::from(src) * alpha + u16::from(*dst) * (255 - alpha)) / 255) as u8;
                }
            }
        }
    });
}

/// Return a 1200 × 1600 cover with the catalogue title and authors.
pub fn generate(title: &str, authors: &str) -> Result<RgbImage, String> {
    let mut image = RgbImage::from_pixel(1200, 1600, Rgb([29, 56, 58]));
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let xx = i64::from(x) - 600;
        let yy = i64::from(y) - 1850;
        let radius = xx * xx + yy * yy;
        if (!(10..1190).contains(&x) || !(10..1590).contains(&y))
            || (356..360).contains(&y) && (512..688).contains(&x)
        {
            *pixel = Rgb([210, 177, 120]);
        } else if radius < 590 * 590 {
            *pixel = Rgb([50, 85, 84]);
        } else if radius < 598 * 598 {
            *pixel = Rgb([212, 180, 128]);
        } else if radius < 640 * 640 {
            *pixel = Rgb([76, 107, 101]);
        }
    }
    let mut fonts = FONTS.lock().map_err(|_| "The font engine is unavailable")?;
    draw_text(
        &mut image,
        &mut fonts,
        title,
        410,
        570,
        98.,
        Color::rgb(251, 244, 220),
    );
    draw_text(
        &mut image,
        &mut fonts,
        authors,
        1010,
        180,
        50.,
        Color::rgb(223, 203, 167),
    );
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::trim;
    use image::{DynamicImage, Rgba, RgbaImage};

    #[test]
    fn trim_respects_alpha_on_rgba_margins_with_opaque_black_artwork() {
        let mut img = RgbaImage::from_pixel(20, 20, Rgba([0, 0, 0, 0]));
        for y in 5..15 {
            for x in 4..16 {
                img.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let cropped = trim(&DynamicImage::ImageRgba8(img)).expect("must crop transparent margin");
        assert_eq!(cropped.width(), 12);
        assert_eq!(cropped.height(), 10);
    }
}
