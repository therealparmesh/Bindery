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
        "CYBOOK" | "MUSE" | "DIVA" | "ORIZON" | "NOOK" | "NOOK_COLOR" => 144,
        "ALEX" | "AZBOOKA" => 120,
        "WEBOS" => 160,
        _ => return Ok(()),
    };
    let parent = rel.parent().unwrap_or(Path::new(""));
    let stem = rel
        .file_stem()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid reader thumbnail name"))?;
    let width = (model == "WEBOS").then_some(120);
    let thumb = covers::thumbnail(&book.file, width, height, 75)?;
    let decoded = || {
        thumb
            .as_ref()
            .map(|t| image::load_from_memory(&t.jpeg).map_err(io::Error::other))
            .transpose()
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
            store(parent, &name, &bookeen(decoded()?, four)?)
        }
        "PDNOVEL" | "PDNOVEL_KOBO" | "LUMIREAD" => {
            let Some(t) = thumb else { return Ok(()) };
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
            store(&dir, &name, &t.jpeg)
        }
        _ => {
            let img = match decoded()? {
                Some(v) => v,
                None => {
                    generated(book)?.resize(width.unwrap_or(height), height, FilterType::Lanczos3)
                }
            };
            match model {
                "ALEX" | "AZBOOKA" => store(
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
