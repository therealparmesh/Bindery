//! Model-specific thumbnail formats used by Bookeen, NOOK, webOS, Alex and Pandigital.
use crate::{
    TransferBook, covers,
    kindle::{subdir, write_at},
};
use image::{DynamicImage, GenericImage, GrayImage, ImageFormat, Luma, imageops::FilterType};
use std::{
    io::{self, Cursor},
    path::Path,
};

fn generated(book: &TransferBook) -> io::Result<DynamicImage> {
    let title = book.metadata["title"].as_str().unwrap_or_default();
    let author = crate::device_db::author_names(&book.metadata["authors"])
        .collect::<Vec<_>>()
        .join(" & ");
    bindery_formats::cover::generate(title, &author)
        .map(DynamicImage::ImageRgb8)
        .map_err(io::Error::other)
}

fn encode(image: &DynamicImage, format: ImageFormat) -> io::Result<Vec<u8>> {
    if format == ImageFormat::Jpeg {
        return bindery_formats::cover::encode_jpeg(image, 75).map_err(io::Error::other);
    }
    let mut data = Cursor::new(Vec::new());
    image
        .write_to(&mut data, format)
        .map_err(io::Error::other)?;
    Ok(data.into_inner())
}

fn bookeen(img: Option<DynamicImage>, four: bool) -> io::Result<Vec<u8>> {
    let Some(img) = img else {
        return Ok(if four {
            include_bytes!("../data/default.t4b").to_vec()
        } else {
            include_bytes!("../data/default.t2b").to_vec()
        });
    };
    let img = if img.width() > 96 || img.height() > 144 {
        img.resize(96, 144, FilterType::Lanczos3)
    } else {
        img
    };
    let img = DynamicImage::ImageRgb8(bindery_formats::cover::flatten_alpha_white(&img)).to_luma8();
    let mut gray = GrayImage::from_pixel(96, 144, Luma([255]));
    gray.copy_from(&img, (96 - img.width()) / 2, (144 - img.height()) / 2)
        .map_err(io::Error::other)?;
    Ok(if four {
        let mut data = b"t4bp".to_vec();
        data.extend(
            gray.as_raw()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| (p[0] & 0xf0) | (p[1] >> 4)),
        );
        data
    } else {
        gray.as_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                p.iter()
                    .fold(0, |v, c| (v << 2) | (c.saturating_sub(1) / 64))
            })
            .collect()
    })
}

pub(crate) fn write(root: &Path, rel: &Path, book: &TransferBook, model: &str) -> io::Result<()> {
    let (max_width, max_height) = match model {
        "PDNOVEL" | "PDNOVEL_KOBO" => (130, 130),
        "LUMIREAD" => (200, 200),
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" => (96, 144),
        "NOOK" => (144, 144),
        "ALEX" => (120, 120),
        "WEBOS" => (120, 160),
        _ => return Ok(()),
    };
    let parent = rel.parent().unwrap_or(Path::new(""));
    let file_name = rel
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid reader thumbnail name"))?;
    let stem = rel
        .file_stem()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid reader thumbnail name"))?;
    let img = covers::fit_image(&book.file, max_width, max_height)?;
    let store = |dir: &Path, name: &str, bytes: &[u8]| -> io::Result<()> {
        let parent = subdir(root, dir, true)?
            .ok_or_else(|| io::Error::other("Missing thumbnail directory"))?;
        write_at(&parent.join(name), bytes)
    };
    match model {
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" => {
            let four = model == "ORIZON";
            let name = if four {
                format!("{file_name}.thn")
            } else {
                format!("{stem}_6090.t2b")
            };
            let img = img.or_else(|| generated(book).ok());
            store(parent, &name, &bookeen(img, four)?)
        }
        "PDNOVEL" | "PDNOVEL_KOBO" | "LUMIREAD" => {
            let img = match img {
                Some(v) => v,
                None => generated(book)?.resize(max_width, max_height, FilterType::Lanczos3),
            };
            let jpeg = encode(&img, ImageFormat::Jpeg)?;
            let (dir, name) = match model {
                "LUMIREAD" => (
                    parent
                        .strip_prefix("books")
                        .map(|rest| Path::new("covers").join(rest))
                        .unwrap_or_else(|_| parent.into()),
                    format!("{file_name}.jpg"),
                ),
                "PDNOVEL_KOBO" => (parent.join(".thumbnail"), format!("{stem}.jpg")),
                _ => (parent.into(), format!("{stem}.jpg")),
            };
            store(&dir, &name, &jpeg)
        }
        _ => {
            let img = match img {
                Some(v) => v,
                None => generated(book)?.resize(max_width, max_height, FilterType::Lanczos3),
            };
            match model {
                "ALEX" => store(
                    &parent.join("covers"),
                    &format!("{stem}.png"),
                    &encode(&img, ImageFormat::Png)?,
                ),
                "WEBOS" => {
                    let dir = parent.join("coverCache");
                    store(
                        &dir,
                        &format!("{stem}-medium.jpg"),
                        &encode(&img, ImageFormat::Jpeg)?,
                    )?;
                    store(
                        &dir,
                        &format!("{stem}-small.jpg"),
                        &encode(
                            &img.resize_exact(52, 69, FilterType::Lanczos3),
                            ImageFormat::Jpeg,
                        )?,
                    )
                }
                _ => store(
                    parent,
                    &format!("{stem}.jpg"),
                    &encode(&img, ImageFormat::Jpeg)?,
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_without_library_art_receive_model_specific_thumbnails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let book = TransferBook {
            file: root.join("original.epub"),
            format: "epub".into(),
            metadata: serde_json::json!({"title":"Harbour","authors":["A Writer"]}),
            plugboards: Default::default(),
            stored: Default::default(),
            template_fields: Default::default(),
        };
        for (model, path) in [
            ("CYBOOK", "books/Book_6090.t2b"),
            ("ORIZON", "books/Book.epub.thn"),
            ("PDNOVEL", "books/Book.jpg"),
            ("PDNOVEL_KOBO", "books/.thumbnail/Book.jpg"),
            ("LUMIREAD", "covers/Book.epub.jpg"),
        ] {
            write(root, Path::new("books/Book.epub"), &book, model).unwrap();
            let data = std::fs::read(root.join(path)).unwrap();
            match model {
                "CYBOOK" => assert_eq!(data.len(), 96 * 144 / 4),
                "ORIZON" => assert!(data.starts_with(b"t4bp") && data.len() == 4 + 96 * 144 / 2),
                _ => assert_eq!(
                    image::load_from_memory(&data).unwrap().height(),
                    if model == "LUMIREAD" { 200 } else { 130 }
                ),
            }
        }
    }

    #[test]
    fn webos_and_rgba_covers_preserve_aspect_without_upscaling_or_jpeg_failure() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let dev = dir.path().join("dev");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        let book = TransferBook {
            file: lib.join("book.mobi"),
            format: "mobi".into(),
            metadata: serde_json::json!({"title":"Harbour","authors":["A Writer"]}),
            plugboards: Default::default(),
            stored: Default::default(),
            template_fields: Default::default(),
        };

        // Wide RGBA PNG saved as cover.jpg must encode cleanly to JPEG and fit 120x160 -> 120x80.
        let wide = image::RgbaImage::from_pixel(600, 400, image::Rgba([20, 80, 160, 128]));
        wide.save_with_format(lib.join("cover.jpg"), ImageFormat::Png)
            .unwrap();
        write(&dev, Path::new(".palmkindle/Book.mobi"), &book, "WEBOS").unwrap();
        let medium = image::load_from_memory(
            &std::fs::read(dev.join(".palmkindle/coverCache/Book-medium.jpg")).unwrap(),
        )
        .unwrap();
        assert_eq!((medium.width(), medium.height()), (120, 80));
        let small = image::load_from_memory(
            &std::fs::read(dev.join(".palmkindle/coverCache/Book-small.jpg")).unwrap(),
        )
        .unwrap();
        assert_eq!((small.width(), small.height()), (52, 69));

        write(&dev, Path::new("my documents/Book.epub"), &book, "NOOK").unwrap();
        let nook =
            image::load_from_memory(&std::fs::read(dev.join("my documents/Book.jpg")).unwrap())
                .unwrap();
        assert_eq!((nook.width(), nook.height()), (144, 96));

        // Small covers below 120x160 must not be upscaled for WEBOS -medium.jpg.
        let tiny = image::RgbImage::from_pixel(80, 100, image::Rgb([10, 20, 30]));
        tiny.save_with_format(lib.join("cover.jpg"), ImageFormat::Jpeg)
            .unwrap();
        write(&dev, Path::new(".palmkindle/Tiny.mobi"), &book, "WEBOS").unwrap();
        let tiny_med = image::load_from_memory(
            &std::fs::read(dev.join(".palmkindle/coverCache/Tiny-medium.jpg")).unwrap(),
        )
        .unwrap();
        assert_eq!((tiny_med.width(), tiny_med.height()), (80, 100));
    }

    #[test]
    fn transparent_rgba_and_exif_rotated_covers_render_white_and_upright() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let dev = dir.path().join("dev");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        let book = TransferBook {
            file: lib.join("book.epub"),
            format: "epub".into(),
            metadata: serde_json::json!({"title":"Harbour","authors":["A Writer"]}),
            plugboards: Default::default(),
            stored: Default::default(),
            template_fields: Default::default(),
        };

        // Transparent RGBA cover must composite over white on both NOOK JPEG and Bookeen .t2b/.thn.
        let transparent = image::RgbaImage::from_pixel(96, 144, image::Rgba([0, 0, 0, 0]));
        transparent
            .save_with_format(lib.join("cover.jpg"), ImageFormat::Png)
            .unwrap();
        write(&dev, Path::new("my documents/Alpha.epub"), &book, "NOOK").unwrap();
        let nook =
            image::load_from_memory(&std::fs::read(dev.join("my documents/Alpha.jpg")).unwrap())
                .unwrap()
                .to_rgb8();
        let px = nook.get_pixel(48, 72);
        assert!(
            px[0] >= 245 && px[1] >= 245 && px[2] >= 245,
            "NOOK transparent cover should be white, got {px:?}"
        );

        write(&dev, Path::new("books/Alpha.epub"), &book, "CYBOOK").unwrap();
        let t2b = std::fs::read(dev.join("books/Alpha_6090.t2b")).unwrap();
        assert!(
            t2b.iter().all(|&b| b == 0xFF),
            "Bookeen 2-bit transparent cover should be all white (0xFF)"
        );

        write(&dev, Path::new("books/Alpha.epub"), &book, "ORIZON").unwrap();
        let thn = std::fs::read(dev.join("books/Alpha.epub.thn")).unwrap();
        assert!(
            thn[4..].iter().all(|&b| b == 0xFF),
            "Bookeen 4-bit transparent cover should be all white (0xFF)"
        );

        // Landscape 120x60 JPEG with EXIF Orientation 6 -> 60x120 portrait on NOOK.
        std::fs::write(
            lib.join("cover.jpg"),
            covers::tests::jpeg_with_exif_orientation(120, 60, 6),
        )
        .unwrap();
        write(&dev, Path::new("my documents/Exif.epub"), &book, "NOOK").unwrap();
        let exif =
            image::load_from_memory(&std::fs::read(dev.join("my documents/Exif.jpg")).unwrap())
                .unwrap();
        assert_eq!((exif.width(), exif.height()), (60, 120));

        // Empty author entries must be filtered, and non-empty authors must actually render.
        let mut with_blank = book.clone();
        with_blank.metadata = serde_json::json!({"title": "Sea", "authors": ["", "Ada"]});
        let mut empty_author = book.clone();
        empty_author.metadata = serde_json::json!({"title": "Sea", "authors": []});
        let mut clean = book;
        clean.metadata = serde_json::json!({"title": "Sea", "authors": ["Ada"]});
        let clean_img = generated(&clean).unwrap().to_rgb8();
        assert_eq!(generated(&with_blank).unwrap().to_rgb8(), clean_img);
        assert_ne!(
            generated(&empty_author).unwrap().to_rgb8(),
            clean_img,
            "generated reader cover must render non-empty authors"
        );
    }
}
