//! Raster cover rendering with Unicode shaping, line wrapping and font fallback.
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use image::RgbImage;
use std::sync::{LazyLock, Mutex};

pub(crate) static FONTS: LazyLock<Mutex<FontSystem>> = LazyLock::new(|| {
    let mut fs = FontSystem::new();
    fs.db_mut()
        .load_font_data(include_bytes!("../assets/Inter-Regular.ttf").to_vec());
    Mutex::new(fs)
});

/// Read post-EXIF-orientation pixel dimensions `(width, height)` without decoding pixels.
pub fn oriented_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::ImageDecoder;
    use image::metadata::Orientation;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => Some((h, w)),
        _ => Some((w, h)),
    }
}

/// Decode an image and apply its EXIF Orientation tag (tag 274) so transcoded output is upright.
pub fn decode_oriented(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    use image::ImageDecoder;
    use image::metadata::Orientation;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("Could not decode cover image: {e}"))?
        .into_decoder()
        .map_err(|e| format!("Could not decode cover image: {e}"))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("Could not decode cover image: {e}"))?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Composite transparent pixels over white for formats and readers without an alpha channel.
pub fn flatten_alpha_white(img: &image::DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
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

/// Encode an image to JPEG, preserving 8-bit grayscale (`ImageLuma8`) as a
/// 1-component grayscale JPEG and compositing any alpha channel over an opaque
/// white background.
pub fn encode_jpeg(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    if let image::DynamicImage::ImageLuma8(gray) = img {
        encoder
            .encode_image(gray)
            .map_err(|e| format!("Could not encode JPEG image: {e}"))?;
        return Ok(out);
    }
    if let image::DynamicImage::ImageRgb8(rgb) = img {
        encoder
            .encode_image(rgb)
            .map_err(|e| format!("Could not encode JPEG image: {e}"))?;
        return Ok(out);
    }
    let rgb = flatten_alpha_white(img);
    encoder
        .encode_image(&rgb)
        .map_err(|e| format!("Could not encode JPEG image: {e}"))?;
    Ok(out)
}

fn edge_median_color(pixels: impl Iterator<Item = [u8; 4]>) -> [u8; 4] {
    let mut ch = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for px in pixels {
        for i in 0..4 {
            ch[i].push(px[i]);
        }
    }
    let mut out = [0u8; 4];
    for i in 0..4 {
        if !ch[i].is_empty() {
            ch[i].sort_unstable();
            out[i] = ch[i][ch[i].len() / 2];
        }
    }
    out
}

fn px_similar(px: [u8; 4], bg: [u8; 4], tol: u8) -> bool {
    (bg[3] <= tol && px[3] <= tol)
        || (px[0].abs_diff(bg[0]) <= tol
            && px[1].abs_diff(bg[1]) <= tol
            && px[2].abs_diff(bg[2]) <= tol
            && px[3].abs_diff(bg[3]) <= tol)
}

fn strip_is_border(pixels: impl Iterator<Item = [u8; 4]>, bg: [u8; 4], tol: u8, len: u32) -> bool {
    let len_usize = len as usize;
    let max_outliers = (len_usize / 50).max(usize::from(len_usize >= 10));
    let mut outliers = 0usize;
    for px in pixels {
        if !px_similar(px, bg, tol) {
            outliers += 1;
            if outliers > max_outliers {
                return false;
            }
        }
    }
    true
}

/// Crop near-uniform margins from each edge independently using each edge's median color,
/// tolerating corner speckles and differing per-edge colors.
/// `fuzz_value` is in `0.0..=255.0` absolute intensity units (matching Calibre's
/// `cover_trim_fuzz_value` tweak, default `10`).
/// Returns `None` when there is no meaningful crop.
fn trim_with_fuzz(img: &image::DynamicImage, fuzz_value: f32) -> Option<image::DynamicImage> {
    use image::GenericImageView;
    let (w, h) = img.dimensions();
    if w < 3 || h < 3 {
        return None;
    }
    let tol = if fuzz_value.is_finite() {
        fuzz_value.clamp(0.0, 255.0).round() as u8
    } else {
        10
    };

    let trim_row_top = |top: &mut u32, bottom: u32, left: u32, right: u32| {
        let span = right - left + 1;
        let bg = edge_median_color((left..=right).map(|x| img.get_pixel(x, *top).0));
        while *top <= bottom
            && strip_is_border(
                (left..=right).map(|x| img.get_pixel(x, *top).0),
                bg,
                tol,
                span,
            )
        {
            *top += 1;
        }
    };
    let trim_row_bottom = |top: u32, bottom: &mut u32, left: u32, right: u32| {
        let span = right - left + 1;
        let bg = edge_median_color((left..=right).map(|x| img.get_pixel(x, *bottom).0));
        while *bottom > top
            && strip_is_border(
                (left..=right).map(|x| img.get_pixel(x, *bottom).0),
                bg,
                tol,
                span,
            )
        {
            *bottom -= 1;
        }
    };

    let mut top = 0u32;
    let mut bottom = h - 1;
    let mut left = 0u32;
    let mut right = w - 1;

    trim_row_top(&mut top, bottom, left, right);
    if top > bottom {
        return None;
    }
    trim_row_bottom(top, &mut bottom, left, right);

    let span_y = bottom - top + 1;
    let left_bg = edge_median_color((top..=bottom).map(|y| img.get_pixel(left, y).0));
    while left <= right
        && strip_is_border(
            (top..=bottom).map(|y| img.get_pixel(left, y).0),
            left_bg,
            tol,
            span_y,
        )
    {
        left += 1;
    }
    if left > right {
        return None;
    }
    let right_bg = edge_median_color((top..=bottom).map(|y| img.get_pixel(right, y).0));
    while right > left
        && strip_is_border(
            (top..=bottom).map(|y| img.get_pixel(right, y).0),
            right_bg,
            tol,
            span_y,
        )
    {
        right -= 1;
    }

    // Retry untrimmed horizontal edges if full-height side borders initially masked them.
    if left > 0 || right < w - 1 {
        if top == 0 {
            trim_row_top(&mut top, bottom, left, right);
            if top > bottom {
                return None;
            }
        }
        if bottom == h - 1 {
            trim_row_bottom(top, &mut bottom, left, right);
        }
    }

    let nw = right - left + 1;
    let nh = bottom - top + 1;
    if nw == w && nh == h {
        return None;
    }
    Some(img.crop_imm(left, top, nw, nh))
}

/// Crop near-uniform margins using Calibre's `cover_trim_fuzz_value` tweak
/// (default `10`, in 0..=255 absolute intensity units).
/// Return None when there is no meaningful crop, so callers can avoid rewriting the cover.
pub fn trim(img: &image::DynamicImage) -> Option<image::DynamicImage> {
    let fuzz = crate::kindle_authors::read_tweak_f32("cover_trim_fuzz_value").unwrap_or(10.0);
    trim_with_fuzz(img, fuzz)
}

/// Normalize Unicode Bidi paragraph separators (`BidiClass::B`) other than `\r`/`\n`
/// to `\n` so `cosmic-text` 0.19 never panics on mixed LTR/RTL text split inside one line.
pub(crate) fn sanitize_bidi_separators(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(|c| {
        matches!(
            c,
            '\u{001C}' | '\u{001D}' | '\u{001E}' | '\u{0085}' | '\u{2029}'
        )
    }) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(
        text.chars()
            .map(|c| match c {
                '\u{001C}' | '\u{001D}' | '\u{001E}' | '\u{0085}' | '\u{2029}' => '\n',
                other => other,
            })
            .collect(),
    )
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
    let clean = sanitize_bidi_separators(text);
    if clean.trim().is_empty() {
        return;
    }
    let mut buffer = Buffer::new(fonts, Metrics::new(size, size * 1.25));
    buffer.set_size(Some(996.), None);
    buffer.set_wrap(Wrap::WordOrGlyph);
    let attrs = Attrs::new().family(Family::Name("Inter"));
    buffer.set_text(clean.trim(), &attrs, Shaping::Advanced, Some(Align::Center));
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

static COVER_BASE: LazyLock<Result<RgbImage, String>> = LazyLock::new(|| {
    image::load_from_memory(include_bytes!("../assets/moonrise.jpg"))
        .map(image::DynamicImage::into_rgb8)
        .map_err(|e| format!("Could not load the cover artwork: {e}"))
});

/// Return a 1200 × 1600 cover with the catalogue title and authors.
pub fn generate(title: &str, authors: &str) -> Result<RgbImage, String> {
    let mut image = COVER_BASE.as_ref().map_err(Clone::clone)?.clone();
    let mut fonts = FONTS.lock().map_err(|_| "The font engine is unavailable")?;
    draw_text(
        &mut image,
        &mut fonts,
        title,
        100,
        450,
        132.,
        Color::rgb(251, 249, 245),
    );
    draw_text(
        &mut image,
        &mut fonts,
        authors,
        575,
        190,
        62.,
        Color::rgb(255, 203, 158),
    );
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::{encode_jpeg, trim, trim_with_fuzz};
    use image::{DynamicImage, GenericImageView, Rgb, RgbImage, Rgba, RgbaImage};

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

    #[test]
    fn trim_tolerates_corner_speckles_and_differing_per_edge_colors() {
        // 40x40 image with distinct border colors on all 4 sides + a dark corner speckle at (0,0)
        // and a 20x20 green artwork core at (10..30, 10..30).
        let mut img = RgbImage::from_pixel(40, 40, Rgb([20, 180, 40]));
        for y in 0..10 {
            for x in 0..40 {
                img.put_pixel(x, y, Rgb([250, 250, 250])); // white top
            }
        }
        for y in 30..40 {
            for x in 0..40 {
                img.put_pixel(x, y, Rgb([15, 15, 15])); // dark bottom
            }
        }
        for y in 10..30 {
            for x in 0..10 {
                img.put_pixel(x, y, Rgb([220, 30, 30])); // red left
            }
            for x in 30..40 {
                img.put_pixel(x, y, Rgb([30, 30, 220])); // blue right
            }
        }
        // Single dark speckle in top-left corner must not prevent trimming.
        img.put_pixel(0, 0, Rgb([0, 0, 0]));

        let cropped =
            trim_with_fuzz(&DynamicImage::ImageRgb8(img), 10.0).expect("must crop all 4 borders");
        assert_eq!(cropped.dimensions(), (20, 20));
        let center = cropped.to_rgb8().get_pixel(10, 10).0;
        assert_eq!(center, [20, 180, 40]);
    }

    #[test]
    fn encode_jpeg_composites_transparent_rgba_over_white() {
        let mut img = RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0]));
        for y in 2..6 {
            for x in 2..6 {
                img.put_pixel(x, y, Rgba([20, 40, 200, 255]));
            }
        }
        let jpeg = encode_jpeg(&DynamicImage::ImageRgba8(img), 95).unwrap();
        let decoded = image::load_from_memory(&jpeg).unwrap().to_rgb8();
        // Transparent corners must be white (not black).
        let corner = decoded.get_pixel(0, 0).0;
        assert!(
            corner[0] > 240 && corner[1] > 240 && corner[2] > 240,
            "expected white background, got {corner:?}"
        );
        // Opaque blue center must stay blue.
        let center = decoded.get_pixel(4, 4).0;
        assert!(
            center[2] > 180 && center[0] < 50,
            "expected blue center, got {center:?}"
        );
    }

    #[test]
    fn exif_orientation_swaps_dimensions_and_rotates_pixels_on_decode() {
        // Build a 12x6 JPEG (red on left half, blue on right half) with an APP1 EXIF Orientation=6 (90° CW).
        let mut raw_img = RgbImage::new(12, 6);
        for y in 0..6 {
            for x in 0..12 {
                raw_img.put_pixel(
                    x,
                    y,
                    if x < 6 {
                        Rgb([220, 20, 20])
                    } else {
                        Rgb([20, 20, 220])
                    },
                );
            }
        }
        let plain_jpeg = encode_jpeg(&DynamicImage::ImageRgb8(raw_img), 95).unwrap();
        // Minimal little-endian TIFF EXIF chunk with tag 0x0112 (Orientation) = 6.
        let exif_payload: Vec<u8> = vec![
            b'E', b'x', b'i', b'f', 0, 0, // APP1 Exif header
            b'I', b'I', 0x2a, 0x00, // Little-endian TIFF magic
            0x08, 0x00, 0x00, 0x00, // IFD0 offset = 8
            0x01, 0x00, // 1 IFD entry
            0x12, 0x01, // Tag 274 (Orientation)
            0x03, 0x00, // Type SHORT (3)
            0x01, 0x00, 0x00, 0x00, // Count = 1
            0x06, 0x00, 0x00, 0x00, // Value = 6 (Rotate 90° CW)
            0x00, 0x00, 0x00, 0x00, // Next IFD = 0
        ];
        let seg_len = (exif_payload.len() + 2) as u16;
        let mut jpeg_with_exif = Vec::with_capacity(plain_jpeg.len() + exif_payload.len() + 4);
        jpeg_with_exif.extend_from_slice(&plain_jpeg[..2]); // SOI
        jpeg_with_exif.extend_from_slice(&[0xFF, 0xE1]); // APP1
        jpeg_with_exif.extend_from_slice(&seg_len.to_be_bytes());
        jpeg_with_exif.extend_from_slice(&exif_payload);
        jpeg_with_exif.extend_from_slice(&plain_jpeg[2..]);

        assert_eq!(super::oriented_dimensions(&jpeg_with_exif), Some((6, 12)));
        let oriented = super::decode_oriented(&jpeg_with_exif).unwrap().to_rgb8();
        assert_eq!(oriented.dimensions(), (6, 12));
        // Left half (red) rotated 90° CW becomes the top half; right half (blue) becomes the bottom half.
        let top = oriented.get_pixel(3, 1).0;
        let bottom = oriented.get_pixel(3, 10).0;
        assert!(top[0] > 180 && top[2] < 60, "expected red top, got {top:?}");
        assert!(
            bottom[2] > 180 && bottom[0] < 60,
            "expected blue bottom, got {bottom:?}"
        );
    }

    #[test]
    fn encode_jpeg_preserves_luma8_as_single_component_grayscale() {
        let gray = image::GrayImage::from_fn(8, 8, |x, y| image::Luma([((x + y) * 16) as u8]));
        let jpeg = encode_jpeg(&DynamicImage::ImageLuma8(gray), 90).unwrap();

        // Parse JPEG SOF0/SOF2 marker to verify Nf == 1 (1-component grayscale).
        let mut i = 2usize;
        let mut sof_components = None;
        while i + 4 <= jpeg.len() {
            if jpeg[i] != 0xFF {
                break;
            }
            while i < jpeg.len() && jpeg[i] == 0xFF {
                i += 1;
            }
            if i >= jpeg.len() {
                break;
            }
            let marker = jpeg[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if i + 2 > jpeg.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([jpeg[i], jpeg[i + 1]]) as usize;
            if matches!(marker, 0xC0 | 0xC2) && seg_len >= 8 && i + 7 < jpeg.len() {
                sof_components = Some(jpeg[i + 7]);
                break;
            }
            i = i.saturating_add(seg_len);
        }
        assert_eq!(
            sof_components,
            Some(1),
            "expected SOF Nf=1 for grayscale JPEG"
        );
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!(decoded.color(), image::ColorType::L8);
    }

    #[test]
    fn generate_handles_unicode_paragraph_separators_with_mixed_bidi_without_panicking() {
        let img = super::generate("Hello\u{2029}مرحبا", "Author\u{0085}עברית").unwrap();
        assert_eq!(img.dimensions(), (1200, 1600));
    }

    #[test]
    fn trim_with_fuzz_uses_calibre_0_to_255_intensity_units() {
        // White border (255) around artwork with intensity 240 (delta 15):
        // Calibre default fuzz=10 (<=10) must preserve artwork; fuzz=120 still crops white
        // border around black (0) artwork without collapsing the whole image.
        let mut img = image::RgbImage::from_pixel(40, 40, image::Rgb([255, 255, 255]));
        for y in 8..32 {
            for x in 8..32 {
                img.put_pixel(x, y, image::Rgb([240, 240, 240]));
            }
        }
        let cropped = trim_with_fuzz(&DynamicImage::ImageRgb8(img), 10.0).unwrap();
        assert_eq!(cropped.width(), 24);
        assert_eq!(cropped.height(), 24);

        let mut high_contrast = image::RgbImage::from_pixel(40, 40, image::Rgb([255, 255, 255]));
        for y in 8..32 {
            for x in 8..32 {
                high_contrast.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        let cropped_120 = trim_with_fuzz(&DynamicImage::ImageRgb8(high_contrast), 120.0).unwrap();
        assert_eq!(cropped_120.width(), 24);
        assert_eq!(cropped_120.height(), 24);
    }
}
