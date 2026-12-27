//! Firmware cover cache written alongside Kobo and tolino sideloads.
use crate::folder::{Profile, Storage};
use crate::kindle::{subdir, write_at};
use image::{DynamicImage, GrayImage, ImageFormat, Rgb, RgbImage, imageops};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::{
    error::Error,
    fs,
    io::{self, Cursor},
    path::{Component, Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
type Size = (u32, u32);
const FULL: &str = " - N3_FULL.parsed";
const COVER_SUFFIXES: &[&str] = &[
    "AndroidBookLoadTablet_Aspect",
    "N3_FULL",
    "N3_LIBRARY_FULL",
    "N3_LIBRARY_GRID",
    "N3_LIBRARY_LIST",
    "N3_LIBRARY_SHELF",
    "N3_SOCIAL_CURRENTREAD",
    "NickelBookCover",
    "bbMediumGridList",
    "iPhoneThumbnail",
];

pub(crate) fn valid_image_id(image: &str) -> bool {
    !image.is_empty()
        && !image.contains(['/', '\\'])
        && matches!(
            Path::new(image).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}

fn image_hash_dir(folder: &Path, image: &str) -> PathBuf {
    let hash = image_hash(image);
    folder
        .join((hash & 255).to_string())
        .join(((hash >> 8) & 255).to_string())
}

fn image_id_variants(image: &str, tolino: bool) -> Vec<String> {
    let mut variants = vec![image.to_owned()];
    if tolino {
        variants.push(image.replace('.', "_"));
        if let Some((stem, ext)) = image.rsplit_once('.') {
            variants.push(format!("{}.{ext}", stem.replace('.', "_")));
        }
    }
    variants.sort();
    variants.dedup();
    variants
}

fn cached_cover_entries(
    main: &Path,
    card_root: Option<&Path>,
    image: &str,
    tolino: bool,
) -> io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    if !valid_image_id(image) {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut roots: Vec<(&Path, &str)> = vec![(main, ".kobo/images"), (main, ".kobo-images")];
    if let Some(card) = card_root {
        roots.push((card, "koboExtStorage/images"));
        roots.push((card, "koboExtStorage/images-cache"));
    }
    let mut files = Vec::new();
    let mut hashed_dirs = Vec::new();
    for name in image_id_variants(image, tolino) {
        if !valid_image_id(&name) {
            continue;
        }
        for &(base, prefix) in &roots {
            for (rel_dir, is_hashed) in [
                (PathBuf::from(prefix), false),
                (image_hash_dir(Path::new(prefix), &name), true),
            ] {
                let Some(dir) = subdir(base, &rel_dir, false)? else {
                    continue;
                };
                let mut found_here = false;
                for suffix in COVER_SUFFIXES {
                    let candidate = dir.join(format!("{name} - {suffix}.parsed"));
                    if candidate
                        .symlink_metadata()
                        .is_ok_and(|m| m.file_type().is_file())
                    {
                        files.push(candidate);
                        found_here = true;
                    }
                }
                if tolino {
                    for candidate in [dir.join(format!("{name}.parsed")), dir.join(&name)] {
                        if candidate
                            .symlink_metadata()
                            .is_ok_and(|m| m.file_type().is_file())
                        {
                            files.push(candidate);
                            found_here = true;
                        }
                    }
                }
                if found_here && is_hashed {
                    hashed_dirs.push(dir);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    hashed_dirs.sort();
    hashed_dirs.dedup();
    Ok((files, hashed_dirs))
}

pub(crate) fn cached_cover_paths(
    main: &Path,
    card_root: Option<&Path>,
    image: &str,
    tolino: bool,
) -> io::Result<Vec<PathBuf>> {
    Ok(cached_cover_entries(main, card_root, image, tolino)?.0)
}

pub(crate) fn remove_cached_covers(
    main: &Path,
    card_root: Option<&Path>,
    image: &str,
    tolino: bool,
) -> io::Result<()> {
    let (files, hashed_dirs) = cached_cover_entries(main, card_root, image, tolino)?;
    for file in files {
        fs::remove_file(file)?;
    }
    for dir in hashed_dirs {
        let _ = fs::remove_dir(&dir);
        if let Some(parent) = dir.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
    Ok(())
}

const LEGACY: &[(&str, Size)] = &[
    (" - iPhoneThumbnail.parsed", (103, 150)),
    (" - bbMediumGridList.parsed", (93, 135)),
    (" - NickelBookCover.parsed", (500, 725)),
    (" - N3_LIBRARY_FULL.parsed", (355, 530)),
    (" - N3_LIBRARY_GRID.parsed", (149, 233)),
    (" - N3_LIBRARY_LIST.parsed", (60, 90)),
    (FULL, (600, 800)),
    (" - N3_SOCIAL_CURRENTREAD.parsed", (120, 186)),
];

/// Only associate volumes already tied to one USB descriptor by the OS.
/// A second firmware database is ambiguous and leaves manual selection available.
pub(crate) fn main_volume(mounts: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    let mut candidates = mounts.iter().filter(|root| {
        root.join(".kobo")
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_dir())
            && root
                .join(".kobo/KoboReader.sqlite")
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_file())
    });
    let first = candidates.next()?;
    candidates.next().is_none().then(|| first.clone())
}

fn version_info(main: &Path) -> String {
    let path = main.join(".kobo/version");
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
        && main
            .join(".kobo")
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_dir())
    {
        fs::read_to_string(path).unwrap_or_default()
    } else {
        String::new()
    }
}

#[derive(Debug, Default)]
pub(crate) struct KoboVersion {
    pub(crate) serial_number: String,
    firmware_raw: String,
    pub(crate) firmware: Vec<u32>,
    pub(crate) model: String,
}

impl KoboVersion {
    pub(crate) fn read(main: &Path) -> Self {
        let raw = version_info(main);
        let trimmed = raw.trim();
        let serial_number = trimmed.split(',').next().unwrap_or("").trim().to_owned();
        let firmware_raw = trimmed.split(',').nth(2).unwrap_or("").trim().to_owned();
        let firmware = firmware_raw
            .split('.')
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap_or_default();
        let model = trimmed.rsplit(',').next().unwrap_or("").trim().to_owned();
        Self {
            serial_number,
            firmware_raw,
            firmware,
            model,
        }
    }

    pub(crate) fn display_firmware_version(&self) -> String {
        if self.firmware.is_empty() {
            self.firmware_raw.clone()
        } else {
            self.firmware
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(".")
        }
    }

    fn model_suffix(&self) -> Option<&str> {
        self.model.get(self.model.len().saturating_sub(3)..)
    }
}

fn cover_cache_dir<'a>(
    main: &'a Path,
    card_root: Option<&'a Path>,
    legacy: bool,
    tolino: bool,
    tree: bool,
    image: &str,
) -> (&'a Path, PathBuf) {
    let (cache_root, prefix) = if let Some(root) = card_root.filter(|_| !legacy) {
        (
            root,
            if tree {
                "koboExtStorage/images-cache"
            } else {
                "koboExtStorage/images"
            },
        )
    } else {
        (
            main,
            if !legacy && (tree || tolino) {
                ".kobo-images"
            } else {
                ".kobo/images"
            },
        )
    };
    let dir = if tree {
        image_hash_dir(Path::new(prefix), image)
    } else {
        PathBuf::from(prefix)
    };
    (cache_root, dir)
}

pub(crate) fn is_tolino(product: u16, main: Option<&Path>) -> bool {
    if matches!(product, 0x5237..=0x5239) {
        return true;
    }
    matches!(product, 0 | 0x4237)
        && main.is_some_and(|p| screen(product, &KoboVersion::read(p).model).1)
}

/// KOBOTOUCH.set_device_name reads the final version-file field for
/// readers sharing the 2024 product ID. Unknown models keep the family name.
pub(crate) fn device_name(product: u16, main: Option<&Path>) -> &'static str {
    match product {
        0x4203 => "Kobo Aura",
        0x4226 => "Kobo Aura Edition 2",
        0x4193 => "Kobo Aura HD",
        0x4213 => "Kobo Aura H2O",
        0x4227 => "Kobo Aura H2O Edition 2",
        0x4173 => "Kobo Glo",
        0x4223 => "Kobo Glo HD",
        0x4183 => "Kobo Mini",
        0x4163 => "Kobo Touch",
        0x4224 => "Kobo Touch 2",
        0x4225 => "Kobo Aura ONE",
        0x4228 => "Kobo Clara HD",
        0x4229 => "Kobo Forma",
        0x4232 => "Kobo Libra H2O",
        0x4230 => "Kobo Nia",
        0x4233 => "Kobo Elipsa",
        0x4231 => "Kobo Sage",
        0x4234 => "Kobo Libra 2",
        0x4235 => "Kobo Clara 2E",
        0x4236 => "Kobo Elipsa 2E",
        0x4238 => "Kobo Clara Colour",
        0x4239 => "Kobo Clara BW",
        0x5237 => "Tolino Vision Color",
        0x5238 => "Tolino Shine Color",
        0x5239 => "Tolino Shine 5",
        0x4237 => {
            let version = main.map(KoboVersion::read).unwrap_or_default();
            match version.model_suffix() {
                Some("390") => "Kobo Libra Colour",
                Some("391") => "Kobo Clara BW",
                Some("393") => "Kobo Clara Colour",
                Some("690") => "Tolino Vision Color",
                Some("691") => "Tolino Shine 5",
                Some("693") => "Tolino Shine Color",
                _ => "Kobo eReader",
            }
        }
        _ => "Kobo eReader",
    }
}

pub(super) fn screen(product: u16, model: &str) -> (Size, bool) {
    // The original 2024 product ID is shared by six readers. Nickel's final
    // version-file field distinguishes their screen and cache conventions.
    let id = model.get(model.len().saturating_sub(3)..).unwrap_or("");
    match (product, id) {
        (0x5238 | 0x5239, _) | (_, "691" | "693") => ((1072, 1448), true),
        (0x5237, _) | (_, "690") => ((1264, 1680), true),
        (0x4228 | 0x4235 | 0x4223 | 0x4238 | 0x4239, _) | (_, "391" | "393") => {
            ((1072, 1448), false)
        }
        (0x4232 | 0x4234, _) | (_, "390") => ((1264, 1680), false),
        (0x4203, _) => ((758, 1014), false),
        (0x4226 | 0x4173 | 0x4230, _) => ((758, 1024), false),
        (0x4193 | 0x4227, _) => ((1080, 1440), false),
        (0x4213, _) => ((1080, 1429), false),
        (0x4225 | 0x4233 | 0x4236, _) => ((1404, 1872), false),
        (0x4229 | 0x4231, _) => ((1440, 1920), false),
        _ => ((600, 800), false),
    }
}

fn touch_images(screen: Size, tolino: bool, db: i64) -> Vec<(&'static str, Size)> {
    if !(0..=300).contains(&db) {
        return vec![];
    }
    if tolino {
        return vec![("", screen)];
    }
    let mut images = vec![
        (" - N3_LIBRARY_FULL.parsed", (355, 530)),
        (" - N3_LIBRARY_GRID.parsed", (149, 223)),
        (FULL, screen),
    ];
    if db <= 53 {
        images.push((" - N3_LIBRARY_LIST.parsed", (60, 90)));
    }
    if (82..=100).contains(&db) {
        images.push((" - AndroidBookLoadTablet_Aspect.parsed", (355, 530)));
    }
    images
}

pub(super) fn image_id(content: &str, tolino: bool, db: i64) -> String {
    let s = content.replace(['/', ':', ' '], "_");
    if tolino && db > 207 {
        return s;
    }
    if tolino
        && db >= 191
        && let Some((stem, ext)) = s.rsplit_once('.')
    {
        return format!("{}.{ext}", stem.replace('.', "_"));
    }
    s.replace('.', "_")
}

fn image_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |acc, b| {
        let h = (acc << 4).wrapping_add(u32::from(b));
        (h ^ ((h & 0xf0000000) >> 23)) & 0x0fffffff
    })
}

fn flatten_rgb(img: &DynamicImage) -> RgbImage {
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

fn gray(p: Rgb<u8>) -> u8 {
    ((11 * u32::from(p[0]) + 16 * u32::from(p[1]) + 5 * u32::from(p[2])) / 32) as u8
}

fn dither(x: u32, y: u32, v: u8) -> u8 {
    // Nickel-compatible ordered 8x8 map, with the 16 values produced by
    // calibre's imageops/ordered_dither.cpp. Coordinates are on the final canvas.
    const MATRIX: [u8; 64] = [
        1, 49, 13, 61, 4, 52, 16, 64, 33, 17, 45, 29, 36, 20, 48, 32, 9, 57, 5, 53, 12, 60, 8, 56,
        41, 25, 37, 21, 44, 28, 40, 24, 3, 51, 15, 63, 2, 50, 14, 62, 35, 19, 47, 31, 34, 18, 46,
        30, 11, 59, 7, 55, 10, 58, 6, 54, 43, 27, 39, 23, 42, 26, 38, 22,
    ];
    let n = u32::from(v) * 961 + 128;
    let t = ((n >> 8) + n) >> 8;
    let threshold = MATRIX[((x % 8) + 8 * (y % 8)) as usize];
    (((t / 64 + u32::from(t % 64 >= u32::from(threshold))) * 17).min(255)) as u8
}

fn nullable_letterbox_color<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<String, D::Error> {
    Ok(<Option<String> as serde::Deserialize>::deserialize(d)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "#000000".into()))
}

/// Cover upload preferences stored in the Kobo and KoboTouch driver configuration files.
#[derive(Clone, serde::Deserialize)]
#[serde(default)]
pub struct Preferences {
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub upload_covers: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub upload_grayscale: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub keep_cover_aspect: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub dithered_covers: bool,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub letterbox_fs_covers: bool,
    #[serde(deserialize_with = "nullable_letterbox_color")]
    pub letterbox_fs_covers_color: String,
    #[serde(deserialize_with = "crate::folder::nullable_bool_false")]
    pub png_covers: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            upload_covers: false,
            upload_grayscale: false,
            keep_cover_aspect: false,
            dithered_covers: false,
            letterbox_fs_covers: false,
            letterbox_fs_covers_color: "#000000".into(),
            png_covers: false,
        }
    }
}
impl Preferences {
    fn from_config(config: &Value, legacy: bool) -> Self {
        if legacy {
            Self {
                upload_covers: crate::kobo_catalogue::json_bool(&config["extra_customization"][1])
                    .unwrap_or(true),
                upload_grayscale: crate::kobo_catalogue::json_bool(
                    &config["extra_customization"][2],
                )
                .unwrap_or(true),
                ..Self::default()
            }
        } else {
            serde_json::from_value(config.clone()).unwrap_or_default()
        }
    }
    fn filename(legacy: bool) -> &'static str {
        if legacy {
            "device_drivers_KOBO.py.json"
        } else {
            "device_drivers_KOBOTOUCH.py.json"
        }
    }
    pub fn load(legacy: bool) -> std::io::Result<Self> {
        Ok(Self::from_config(
            &crate::folder::config_file(Self::filename(legacy))?,
            legacy,
        ))
    }
    fn ensure_legacy_options(
        object: &mut serde_json::Map<String, Value>,
    ) -> std::io::Result<&mut Vec<Value>> {
        let options = object
            .entry("extra_customization")
            .or_insert_with(|| serde_json::json!([]));
        if options.is_null() {
            *options = serde_json::json!([]);
        }
        let arr = options
            .as_array_mut()
            .ok_or_else(|| std::io::Error::other("Invalid original Kobo options"))?;
        for default in serde_json::json!(["tags", true, true, true, false, false, false])
            .as_array()
            .unwrap()
            .iter()
            .skip(arr.len())
        {
            arr.push(default.clone());
        }
        Ok(arr)
    }

    pub fn set_upload_covers(legacy: bool, enabled: bool) -> std::io::Result<()> {
        crate::folder::edit_config_json(Self::filename(legacy), |object| {
            if legacy {
                Self::ensure_legacy_options(object)?[1] = enabled.into();
            } else {
                object.insert("upload_covers".into(), enabled.into());
            }
            Ok(())
        })
    }
}

struct Options {
    gray: bool,
    dither: bool,
    aspect: bool,
    letterbox: bool,
    background: Rgb<u8>,
    png: bool,
}

impl Options {
    fn new(config: &Preferences) -> Self {
        let gray = config.upload_grayscale;
        let hex = config
            .letterbox_fs_covers_color
            .trim()
            .strip_prefix('#')
            .unwrap_or_default();
        let n = if hex.len() == 3 {
            u32::from_str_radix(hex, 16)
                .map(|v| {
                    let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                    ((r * 0x11) << 16) | ((g * 0x11) << 8) | (b * 0x11)
                })
                .unwrap_or(0)
        } else {
            u32::from_str_radix(hex, 16).unwrap_or(0)
        };
        Self {
            gray,
            dither: gray && config.dithered_covers,
            aspect: config.keep_cover_aspect,
            letterbox: config.letterbox_fs_covers,
            background: Rgb([(n >> 16) as u8, (n >> 8) as u8, n as u8]),
            png: config.png_covers,
        }
    }
    fn render(&self, img: &RgbImage, bounds: Size, full: bool) -> Result<Vec<u8>> {
        let (mut w, mut h) = bounds;
        if self.aspect {
            let ar = f64::from(img.width()) / f64::from(img.height());
            let scaled = (f64::from(h) * ar).round_ties_even() as u32;
            if (full && scaled <= w) || (!full && scaled >= w) {
                w = scaled;
            } else {
                h = (f64::from(w) / ar).round_ties_even() as u32;
            }
        }
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 64_000_000 {
            return Err("Unsupported Kobo cover aspect ratio".into());
        }
        let mut picture = imageops::resize(img, w, h, imageops::FilterType::Triangle);
        if full && self.aspect && self.letterbox && (w, h) != bounds {
            let mut canvas = RgbImage::from_pixel(bounds.0, bounds.1, self.background);
            imageops::replace(
                &mut canvas,
                &picture,
                i64::from((bounds.0 - w) / 2),
                i64::from((bounds.1 - h) / 2),
            );
            picture = canvas;
        }
        let output = if self.gray {
            DynamicImage::ImageLuma8(GrayImage::from_fn(
                picture.width(),
                picture.height(),
                |x, y| {
                    let value = gray(*picture.get_pixel(x, y));
                    image::Luma([if self.dither {
                        dither(x, y, value)
                    } else {
                        value
                    }])
                },
            ))
        } else {
            DynamicImage::ImageRgb8(picture)
        };
        if self.png {
            let mut bytes = Cursor::new(Vec::new());
            output.write_to(&mut bytes, ImageFormat::Png)?;
            Ok(bytes.into_inner())
        } else {
            Ok(bindery_formats::cover::encode_jpeg(&output, 90)?)
        }
    }
}

pub(crate) fn write(
    root: &Path,
    rel: &Path,
    profile: &Profile,
    slot: Storage,
    cover: &Path,
    config: &Value,
) -> Result<()> {
    let legacy = profile.config == "KOBO";
    let prefs = Preferences::from_config(config, legacy);
    if !prefs.upload_covers
        || !cover
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
    {
        return Ok(());
    }
    let main = if slot == Storage::Main {
        root
    } else if let Some(main) = &profile.main_storage {
        main
    } else {
        return Ok(());
    };
    let main = main.canonicalize()?;
    let Some(firmware_dir) = subdir(&main, Path::new(".kobo"), false)? else {
        return Ok(());
    };
    let db_path = firmware_dir.join("KoboReader.sqlite");
    if !db_path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
    {
        return Ok(());
    }
    let (reader, ctx) = crate::kobo_db::open_read(&main)?;
    let db = &reader.db;
    let db_version = ctx.db_version;
    let version = &ctx.version;
    let fw = version.firmware.as_slice();
    let (screen, tolino) = screen(profile.usb_product, &version.model);
    let tree = !legacy && !tolino && fw >= &[2, 9, 0][..];
    let card = slot != Storage::Main;
    if !legacy && card && (db_version < 77 || fw < &[2, 4, 1][..]) {
        return Ok(());
    }
    let relative = rel.to_string_lossy().replace('\\', "/");
    let raw = legacy
        && matches!(version.firmware_raw.as_str(), "1.0" | "1.4" | "1.7.4")
        && matches!(
            rel.extension().and_then(|s| s.to_str()),
            Some("rtf" | "txt" | "htm" | "html")
        );
    let id = format!(
        "{}{}{}",
        if raw { "" } else { "file://" },
        if card { "/mnt/sd/" } else { "/mnt/onboard/" },
        relative
    );
    let row: Option<Option<String>> =
        if crate::device_db::has(db, "content", "ImageId").map_err(crate::kobo_db::map_error)? {
            db.query_row(
                "SELECT ImageId FROM content WHERE BookID IS NULL AND ContentID=?",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(crate::kobo_db::map_error)?
        } else {
            None
        };
    let image = match row {
        Some(Some(id)) if !id.is_empty() => id,
        _ if !legacy => image_id(&id, tolino, db_version),
        _ => return Ok(()),
    };
    if !valid_image_id(&image) {
        return Ok(());
    }
    let (cache_root, dir) = cover_cache_dir(
        main.as_path(),
        card.then_some(root),
        legacy,
        tolino,
        tree,
        &image,
    );
    let Some(dir) = subdir(cache_root, &dir, !legacy)? else {
        return Ok(());
    };
    let images = if legacy {
        LEGACY.to_vec()
    } else {
        touch_images(screen, tolino, db_version)
    };
    let options = Options::new(&prefs);
    let mut picture = None;
    for (suffix, size) in images {
        let path = dir.join(format!("{image}{suffix}"));
        match path.symlink_metadata() {
            Ok(m) if !m.file_type().is_file() => continue,
            Err(_) if legacy => continue,
            _ => (),
        }
        if picture.is_none() {
            let raw_cover = fs::read(cover)?;
            let decoded = bindery_formats::cover::decode_oriented(&raw_cover)?;
            picture = Some(flatten_rgb(&decoded));
        }
        write_at(
            &path,
            &options.render(
                picture.as_ref().unwrap(),
                size,
                suffix == FULL || suffix.is_empty(),
            )?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ensure_legacy_options_normalizes_null_and_preserves_extra_entries() {
        let mut obj = serde_json::Map::from_iter([(
            "extra_customization".to_owned(),
            serde_json::Value::Null,
        )]);
        Preferences::ensure_legacy_options(&mut obj).unwrap()[1] = false.into();
        let arr = obj["extra_customization"].as_array().unwrap();
        assert_eq!(arr[1], serde_json::json!(false));
        assert_eq!(arr[2], serde_json::json!(true));

        let mut custom = serde_json::Map::from_iter([(
            "extra_customization".to_owned(),
            serde_json::json!(["tags", true, true, false, false, true, false, "custom"]),
        )]);
        Preferences::ensure_legacy_options(&mut custom).unwrap()[1] = false.into();
        assert_eq!(custom["extra_customization"][1], false);
        assert_eq!(custom["extra_customization"][7], "custom");
    }
    #[test]
    fn card_uses_only_the_unique_main_on_its_own_usb_reader() {
        let tmp = tempfile::tempdir().unwrap();
        let roots: Vec<_> = ["Card", "Main", "Other"].map(|s| tmp.path().join(s)).into();
        for root in &roots {
            std::fs::create_dir_all(root.join(".kobo")).unwrap();
        }
        assert_eq!(main_volume(&roots), None);
        std::fs::write(roots[1].join(".kobo/KoboReader.sqlite"), []).unwrap();
        assert_eq!(main_volume(&roots), Some(roots[1].clone()));
        std::fs::write(roots[2].join(".kobo/KoboReader.sqlite"), []).unwrap();
        assert_eq!(main_volume(&roots), None);
    }

    #[test]
    fn write_uploads_covers_when_existing_content_row_has_null_or_empty_image_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let kobo_dir = root.join(".kobo");
        fs::create_dir_all(&kobo_dir).unwrap();
        fs::write(
            kobo_dir.join("version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db = rusqlite::Connection::open(kobo_dir.join("KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, BookID TEXT, ImageId TEXT);
             INSERT INTO content (ContentID, BookID, ImageId) VALUES
               ('file:///mnt/onboard/Author/NullCover.epub', NULL, NULL),
               ('file:///mnt/onboard/Author/EmptyCover.epub', NULL, '');",
        )
        .unwrap();
        drop(db);

        let cover_path = tmp.path().join("cover.jpg");
        RgbImage::from_pixel(12, 18, Rgb([40, 80, 120]))
            .save(&cover_path)
            .unwrap();

        let mut profile = Profile::folder();
        profile.config = "KOBOTOUCH".into();
        profile.usb_product = 0x4232;
        let config = serde_json::json!({"upload_covers": true});

        for rel_str in ["Author/NullCover.epub", "Author/EmptyCover.epub"] {
            write(
                &root,
                Path::new(rel_str),
                &profile,
                Storage::Main,
                &cover_path,
                &config,
            )
            .unwrap();
            let content_id = format!("file:///mnt/onboard/{rel_str}");
            let img_id = image_id(&content_id, false, 175);
            let hash = image_hash(&img_id);
            let full = root
                .join(".kobo-images")
                .join((hash & 255).to_string())
                .join(((hash >> 8) & 255).to_string())
                .join(format!("{img_id}{FULL}"));
            assert!(
                fs::metadata(&full).is_ok_and(|m| m.len() > 0),
                "expected cover file at {} for {rel_str}",
                full.display()
            );
        }

        // Legacy KOBO still skips when ImageId is NULL or empty.
        let legacy_images = kobo_dir.join("images");
        fs::create_dir_all(&legacy_images).unwrap();
        let mut legacy_profile = Profile::folder();
        legacy_profile.config = "KOBO".into();
        let legacy_config = serde_json::json!({"extra_customization": ["tags", true, true]});
        for rel_str in ["Author/NullCover.epub", "Author/EmptyCover.epub"] {
            write(
                &root,
                Path::new(rel_str),
                &legacy_profile,
                Storage::Main,
                &cover_path,
                &legacy_config,
            )
            .unwrap();
        }
        assert_eq!(fs::read_dir(&legacy_images).unwrap().count(), 0);
    }

    #[test]
    fn write_composites_transparent_rgba_png_cover_over_white() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let kobo_dir = root.join(".kobo");
        fs::create_dir_all(&kobo_dir).unwrap();
        fs::write(
            kobo_dir.join("version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db = rusqlite::Connection::open(kobo_dir.join("KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, BookID TEXT, ImageId TEXT);",
        )
        .unwrap();
        drop(db);

        // Save an RGBA PNG with transparent [0, 0, 0, 0] margins and opaque blue center as cover.jpg.
        let mut rgba = image::RgbaImage::from_pixel(40, 40, image::Rgba([0, 0, 0, 0]));
        for y in 12..28 {
            for x in 12..28 {
                rgba.put_pixel(x, y, image::Rgba([20, 40, 200, 255]));
            }
        }
        let cover_path = tmp.path().join("cover.jpg");
        rgba.save_with_format(&cover_path, ImageFormat::Png)
            .unwrap();

        let mut profile = Profile::folder();
        profile.config = "KOBOTOUCH".into();
        profile.usb_product = 0x4232;

        for (label, config) in [
            ("color jpeg", serde_json::json!({"upload_covers": true})),
            (
                "grayscale jpeg",
                serde_json::json!({"upload_covers": true, "upload_grayscale": true}),
            ),
            (
                "color png",
                serde_json::json!({"upload_covers": true, "png_covers": true}),
            ),
        ] {
            write(
                &root,
                Path::new("Author/Alpha.epub"),
                &profile,
                Storage::Main,
                &cover_path,
                &config,
            )
            .unwrap();
            let content_id = "file:///mnt/onboard/Author/Alpha.epub";
            let img_id = image_id(content_id, false, 175);
            let full =
                image_hash_dir(&root.join(".kobo-images"), &img_id).join(format!("{img_id}{FULL}"));
            let decoded = image::load_from_memory(&fs::read(&full).unwrap())
                .unwrap()
                .to_rgb8();
            let corner = decoded.get_pixel(2, 2).0;
            assert!(
                corner[0] > 240 && corner[1] > 240 && corner[2] > 240,
                "{label}: expected transparent corner composited over white, got {corner:?}"
            );
            let center = decoded
                .get_pixel(decoded.width() / 2, decoded.height() / 2)
                .0;
            if label.starts_with("color") {
                assert!(
                    center[2] > 160 && center[0] < 60,
                    "{label}: expected blue center, got {center:?}"
                );
            } else {
                assert!(
                    center[0] < 120,
                    "{label}: expected darker grayscale center, got {center:?}"
                );
            }
        }
    }

    #[test]
    fn write_applies_exif_orientation_6_to_jpeg_cover() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let kobo_dir = root.join(".kobo");
        fs::create_dir_all(&kobo_dir).unwrap();
        fs::write(
            kobo_dir.join("version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db = rusqlite::Connection::open(kobo_dir.join("KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, BookID TEXT, ImageId TEXT);",
        )
        .unwrap();
        drop(db);

        // 120x60 landscape JPEG (red left half, blue right half) with EXIF Orientation 6 (90° CW).
        let mut raw_img = RgbImage::new(120, 60);
        for y in 0..60 {
            for x in 0..120 {
                raw_img.put_pixel(
                    x,
                    y,
                    if x < 60 {
                        Rgb([220, 20, 20])
                    } else {
                        Rgb([20, 20, 220])
                    },
                );
            }
        }
        let plain_jpeg =
            bindery_formats::cover::encode_jpeg(&DynamicImage::ImageRgb8(raw_img), 95).unwrap();
        let exif_payload: Vec<u8> = vec![
            b'E', b'x', b'i', b'f', 0, 0, // APP1 Exif header
            b'I', b'I', 0x2a, 0x00, // Little-endian TIFF magic
            0x08, 0x00, 0x00, 0x00, // IFD0 offset = 8
            0x01, 0x00, // 1 IFD entry
            0x12, 0x01, // Tag 274 (Orientation)
            0x03, 0x00, // Type SHORT
            0x01, 0x00, 0x00, 0x00, // Count = 1
            0x06, 0x00, 0x00, 0x00, // Value = 6 (Rotate 90° CW)
            0x00, 0x00, 0x00, 0x00, // Next IFD = 0
        ];
        let seg_len = (exif_payload.len() + 2) as u16;
        let mut jpeg_with_exif = Vec::with_capacity(plain_jpeg.len() + exif_payload.len() + 4);
        jpeg_with_exif.extend_from_slice(&plain_jpeg[..2]);
        jpeg_with_exif.extend_from_slice(&[0xFF, 0xE1]);
        jpeg_with_exif.extend_from_slice(&seg_len.to_be_bytes());
        jpeg_with_exif.extend_from_slice(&exif_payload);
        jpeg_with_exif.extend_from_slice(&plain_jpeg[2..]);

        let cover_path = tmp.path().join("cover.jpg");
        fs::write(&cover_path, &jpeg_with_exif).unwrap();

        let mut profile = Profile::folder();
        profile.config = "KOBOTOUCH".into();
        profile.usb_product = 0x4232;
        let config = serde_json::json!({
            "upload_covers": true,
            "keep_cover_aspect": true
        });
        write(
            &root,
            Path::new("Author/Oriented.epub"),
            &profile,
            Storage::Main,
            &cover_path,
            &config,
        )
        .unwrap();

        let content_id = "file:///mnt/onboard/Author/Oriented.epub";
        let img_id = image_id(content_id, false, 175);
        let full =
            image_hash_dir(&root.join(".kobo-images"), &img_id).join(format!("{img_id}{FULL}"));
        let decoded = image::load_from_memory(&fs::read(&full).unwrap())
            .unwrap()
            .to_rgb8();
        assert!(
            decoded.height() > decoded.width(),
            "EXIF Orientation 6 must rotate 120x60 into portrait, got {}x{}",
            decoded.width(),
            decoded.height()
        );
        let top = decoded
            .get_pixel(decoded.width() / 2, decoded.height() / 4)
            .0;
        let bottom = decoded
            .get_pixel(decoded.width() / 2, decoded.height() * 3 / 4)
            .0;
        assert!(
            top[0] > 180 && top[2] < 60,
            "expected red top half after 90° CW rotation, got {top:?}"
        );
        assert!(
            bottom[2] > 180 && bottom[0] < 60,
            "expected blue bottom half after 90° CW rotation, got {bottom:?}"
        );
    }

    #[test]
    fn write_handles_zero_row_dbversion_missing_image_id_and_integer_prefs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let kobo_dir = root.join(".kobo");
        fs::create_dir_all(&kobo_dir).unwrap();
        fs::write(
            kobo_dir.join("version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db = rusqlite::Connection::open(kobo_dir.join("KoboReader.sqlite")).unwrap();
        // 0-row dbversion AND content table without ImageId column.
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, BookID TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Legacy.epub', NULL);",
        )
        .unwrap();
        drop(db);

        let cover_path = tmp.path().join("cover.jpg");
        RgbImage::from_pixel(16, 24, Rgb([40, 80, 120]))
            .save(&cover_path)
            .unwrap();

        let mut profile = Profile::folder();
        profile.config = "KOBOTOUCH".into();
        profile.usb_product = 0x4232;
        let config = serde_json::json!({
            "upload_covers": 1,
            "upload_grayscale": 0,
            "keep_cover_aspect": 1
        });
        write(
            &root,
            Path::new("Legacy.epub"),
            &profile,
            Storage::Main,
            &cover_path,
            &config,
        )
        .unwrap();

        let img_id = image_id("file:///mnt/onboard/Legacy.epub", false, 0);
        let full =
            image_hash_dir(&root.join(".kobo-images"), &img_id).join(format!("{img_id}{FULL}"));
        assert!(
            full.is_file(),
            "expected uploaded cover at {}",
            full.display()
        );
    }

    #[test]
    fn remove_cached_covers_handles_tolino_variants_and_prunes_empty_hash_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("Reader");
        fs::create_dir_all(main.join(".kobo-images")).unwrap();
        let main = main.canonicalize().unwrap();

        // 1. Kobo hashed cover dirs are removed after deleting files, while .kobo-images stays.
        let kobo_id = image_id("file:///mnt/onboard/Dune.epub", false, 175);
        let hashed = image_hash_dir(&main.join(".kobo-images"), &kobo_id);
        fs::create_dir_all(&hashed).unwrap();
        let full = hashed.join(format!("{kobo_id}{FULL}"));
        fs::write(&full, b"cover").unwrap();
        remove_cached_covers(&main, None, &kobo_id, false).unwrap();
        assert!(!full.exists());
        assert!(!hashed.exists(), "empty leaf hash dir must be pruned");
        assert!(
            !hashed.parent().unwrap().exists(),
            "empty parent hash dir must be pruned"
        );
        assert!(
            main.join(".kobo-images").is_dir(),
            ".kobo-images root must remain"
        );

        // 2. Tolino flat variants (bare, .parsed, dot-replaced) are all removed.
        let tolino_id = image_id("file:///mnt/onboard/a.b.epub", true, 208);
        let flat = main.join(".kobo-images");
        let files = [
            flat.join(&tolino_id),
            flat.join("file____mnt_onboard_a_b.epub.parsed"),
            flat.join("file____mnt_onboard_a_b_epub - N3_FULL.parsed"),
        ];
        for f in &files {
            fs::write(f, b"img").unwrap();
        }
        remove_cached_covers(&main, None, &tolino_id, true).unwrap();
        for f in &files {
            assert!(!f.exists(), "expected {} to be deleted", f.display());
        }
    }

    fn jpeg_sof_components(jpeg: &[u8]) -> Option<u8> {
        let mut i = 2usize;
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
                return Some(jpeg[i + 7]);
            }
            i = i.saturating_add(seg_len);
        }
        None
    }

    #[test]
    fn write_encodes_grayscale_and_dithered_jpegs_as_single_component_luma() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Kobo");
        let kobo_dir = root.join(".kobo");
        fs::create_dir_all(&kobo_dir).unwrap();
        fs::write(
            kobo_dir.join("version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db = rusqlite::Connection::open(kobo_dir.join("KoboReader.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT PRIMARY KEY, BookID TEXT, ImageId TEXT);",
        )
        .unwrap();
        drop(db);

        let cover_path = tmp.path().join("cover.png");
        let color = RgbImage::from_fn(24, 36, |x, y| {
            Rgb([(x * 10) as u8, (y * 6) as u8, ((x + y) * 4) as u8])
        });
        color
            .save_with_format(&cover_path, ImageFormat::Png)
            .unwrap();

        let mut profile = Profile::folder();
        profile.config = "KOBOTOUCH".into();
        profile.usb_product = 0x4232;

        for (label, config, expected_nf, expected_color) in [
            (
                "grayscale",
                serde_json::json!({"upload_covers": true, "upload_grayscale": true}),
                1u8,
                image::ColorType::L8,
            ),
            (
                "dithered",
                serde_json::json!({
                    "upload_covers": true,
                    "upload_grayscale": true,
                    "dithered_covers": true
                }),
                1u8,
                image::ColorType::L8,
            ),
            (
                "color",
                serde_json::json!({"upload_covers": true, "upload_grayscale": false}),
                3u8,
                image::ColorType::Rgb8,
            ),
        ] {
            let rel = format!("Author/{label}.epub");
            write(
                &root,
                Path::new(&rel),
                &profile,
                Storage::Main,
                &cover_path,
                &config,
            )
            .unwrap();
            let content_id = format!("file:///mnt/onboard/{rel}");
            let img_id = image_id(&content_id, false, 175);
            let full =
                image_hash_dir(&root.join(".kobo-images"), &img_id).join(format!("{img_id}{FULL}"));
            let bytes = fs::read(&full).unwrap();
            assert_eq!(
                jpeg_sof_components(&bytes),
                Some(expected_nf),
                "{label}: expected SOF Nf={expected_nf}"
            );
            let decoded = image::load_from_memory(&bytes).unwrap();
            assert_eq!(
                decoded.color(),
                expected_color,
                "{label}: unexpected decoded color type"
            );
        }
    }
}
