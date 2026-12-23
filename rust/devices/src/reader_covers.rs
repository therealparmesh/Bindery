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
    let author = book.metadata["authors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join(" & ");
    bindery_formats::cover::generate(title, &author)
        .map(DynamicImage::ImageRgb8)
        .map_err(io::Error::other)
}

fn encode(image: &DynamicImage, format: ImageFormat) -> io::Result<Vec<u8>> {
    let mut data = Cursor::new(Vec::new());
    if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(image.to_rgb8())
            .write_to(&mut data, format)
            .map_err(io::Error::other)?;
    } else {
        image
            .write_to(&mut data, format)
            .map_err(io::Error::other)?;
    }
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
    let img = img.to_luma8();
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
    let height = match model {
        "PDNOVEL" | "PDNOVEL_KOBO" => 130,
        "LUMIREAD" => 200,
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" | "NOOK" => 144,
        "ALEX" => 120,
        "WEBOS" => 160,
        _ => return Ok(()),
    };
    let parent = rel.parent().unwrap_or(Path::new(""));
    let stem = rel
        .file_stem()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid reader thumbnail name"))?;
    let img = if model == "WEBOS" {
        covers::resized_image(&book.file, None, height)?
            .map(|i| i.resize(120, height, FilterType::Lanczos3))
    } else {
        covers::resized_image(&book.file, None, height)?
    };
    let store = |dir: &Path, name: &str, bytes: &[u8]| -> io::Result<()> {
        let parent = subdir(root, dir, true)?
            .ok_or_else(|| io::Error::other("Missing thumbnail directory"))?;
        write_at(&parent.join(name), bytes)
    };
    match model {
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" => {
            let four = model == "ORIZON";
            let name = if four {
                format!("{}.thn", rel.file_name().unwrap().to_string_lossy())
            } else {
                format!("{stem}_6090.t2b")
            };
            let img = img.or_else(|| generated(book).ok());
            store(parent, &name, &bookeen(img, four)?)
        }
        "PDNOVEL" | "PDNOVEL_KOBO" | "LUMIREAD" => {
            let img = match img {
                Some(v) => v,
                None => generated(book)?.resize(height, height, FilterType::Lanczos3),
            };
            let jpeg = encode(&img, ImageFormat::Jpeg)?;
            let (dir, name) = match model {
                "LUMIREAD" => (
                    parent
                        .strip_prefix("books")
                        .map(|rest| Path::new("covers").join(rest))
                        .unwrap_or_else(|_| parent.into()),
                    format!("{}.jpg", rel.file_name().unwrap().to_string_lossy()),
                ),
                "PDNOVEL_KOBO" => (parent.join(".thumbnail"), format!("{stem}.jpg")),
                _ => (parent.into(), format!("{stem}.jpg")),
            };
            store(&dir, &name, &jpeg)
        }
        _ => {
            let img = match img {
                Some(v) => v,
                None => generated(book)?.resize(
                    if model == "WEBOS" { 120 } else { height },
                    height,
                    FilterType::Lanczos3,
                ),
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
}
