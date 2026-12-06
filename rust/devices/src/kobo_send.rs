//! KOBOTOUCH.upload_books preparation and post-transfer firmware updates.
use crate::folder::{self, Profile, Storage, TransferBook};
use crate::kobo_covers::{self, image_id, screen, version_info};
mod condition;
use rusqlite::OpenFlags;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_map: Option<Vec<String>>,
    pub kepubify: bool,
    #[serde(deserialize_with = "nullable_text")]
    pub template_for_kepubify: String,
    pub override_kobo_replace_existing: bool,
    pub affect_hyphenation: bool,
    pub disable_hyphenation: bool,
    pub hyphenation_min_chars: i32,
    pub hyphenation_min_chars_before: i32,
    pub hyphenation_min_chars_after: i32,
    pub hyphenation_limit_lines: i32,
    pub modify_css: bool,
    pub per_device_css: String,
}
fn nullable_text<'a, D: serde::Deserializer<'a>>(d: D) -> Result<String, D::Error> {
    Ok(<Option<String> as serde::Deserialize>::deserialize(d)?.unwrap_or_default())
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            format_map: None,
            kepubify: true,
            template_for_kepubify: String::new(),
            override_kobo_replace_existing: true,
            affect_hyphenation: false,
            disable_hyphenation: false,
            hyphenation_min_chars: 6,
            hyphenation_min_chars_before: 3,
            hyphenation_min_chars_after: 3,
            hyphenation_limit_lines: 2,
            modify_css: false,
            per_device_css: "{}".into(),
        }
    }
}
impl Settings {
    const FILE: &str = "device_drivers_KOBOTOUCH.py.json";
    fn from_config(v: &Value) -> io::Result<Self> {
        if v.is_null() {
            Ok(Self::default())
        } else {
            serde_json::from_value(v.clone()).map_err(io::Error::other)
        }
    }
    pub fn load() -> io::Result<Self> {
        Self::from_config(&folder::config_file(Self::FILE)?)
    }
    pub fn save(&self) -> io::Result<()> {
        let _: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&self.per_device_css).map_err(io::Error::other)?;
        let dir = folder::config_dir()
            .ok_or_else(|| io::Error::other("No Bindery settings directory"))?;
        let _lock = folder::driver_config_lock(&dir)?;
        let mut v = folder::config_file(Self::FILE)?;
        if v.is_null() {
            v = serde_json::json!({});
        }
        let dst = v
            .as_object_mut()
            .ok_or_else(|| io::Error::other("Invalid KoboTouch settings"))?;
        let Value::Object(fields) = serde_json::to_value(self)? else {
            unreachable!()
        };
        dst.extend(fields);
        folder::save_json(&dir.join(Self::FILE), &v)
    }
}

pub fn effective_product(product: u16, main: Option<&Path>) -> u16 {
    let Some(main) = main.filter(|_| product == 0x4237) else {
        return product;
    };
    let version = version_info(main);
    let model = version.trim().rsplit(',').next().unwrap_or("");
    [
        ("391", 0x4239),
        ("393", 0x4238),
        ("691", 0x5239),
        ("693", 0x5238),
        ("690", 0x5237),
    ]
    .into_iter()
    .find_map(|(suffix, product)| model.ends_with(suffix).then_some(product))
    .unwrap_or(product)
}
fn css_for(main: Option<&Path>, product: u16, prefs: &Settings) -> io::Result<String> {
    if !prefs.modify_css {
        return Ok(String::new());
    }
    let mut all = Vec::new();
    let pid = effective_product(product, main);
    if let Some(main) = main {
        let extra = main.join("kobo_extra.css");
        if extra
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        {
            let raw = fs::read(extra)?;
            all.push(String::from_utf8_lossy(&raw).into_owned());
        }
    }
    let css: std::collections::BTreeMap<String, String> =
        serde_json::from_str(if prefs.per_device_css.is_empty() {
            "{}"
        } else {
            &prefs.per_device_css
        })
        .map_err(io::Error::other)?;
    for key in ["pid=-1".to_owned(), format!("pid={pid}")] {
        if let Some(s) = css.get(&key).filter(|s| !s.is_empty()) {
            all.push(s.clone());
        }
    }
    Ok(all.join("\n\n"))
}
pub(super) struct Copy {
    pub dir: tempfile::TempDir,
    pub kepub: bool,
}
impl Copy {
    pub(crate) fn file(&self) -> PathBuf {
        self.dir.path().join(if self.kepub {
            "send.kepub"
        } else {
            "send.epub"
        })
    }
}
pub(super) fn prepare(
    main: Option<&Path>,
    product: u16,
    settings: &Value,
    book: &TransferBook,
    source: &Path,
) -> io::Result<Option<Copy>> {
    if !matches!(book.format.as_str(), "epub" | "kepub") {
        return Ok(None);
    }
    let prefs = Settings::from_config(settings)?;
    let can_convert =
        book.format == "epub" && prefs.kepubify && !kobo_covers::is_tolino(product, main);
    let convert = can_convert
        && (prefs.template_for_kepubify.is_empty()
            || condition::matches(&prefs.template_for_kepubify, book)?);
    let css = css_for(main, product, &prefs)?;
    if !convert && css.trim().is_empty() {
        return Ok(None);
    }
    if bindery_formats::epub_has_encrypted_content(source).map_err(io::Error::other)? {
        return Ok(None);
    }
    let new = Copy {
        dir: tempfile::tempdir()?,
        kepub: convert,
    };
    if convert {
        let opts = bindery_formats::KepubOptions {
            affect_hyphenation: prefs.affect_hyphenation,
            disable_hyphenation: prefs.disable_hyphenation,
            min_chars: prefs.hyphenation_min_chars,
            min_chars_before: prefs.hyphenation_min_chars_before,
            min_chars_after: prefs.hyphenation_min_chars_after,
            limit_lines: prefs.hyphenation_limit_lines,
            prefer_justification: bindery_catalogue::kepub_preferences::Defaults::load()
                .is_ok_and(|p| p.kepub_prefer_justification),
            extra_css: css,
            ..Default::default()
        };
        bindery_formats::kepubify_epub(source, &new.file(), &opts).map_err(io::Error::other)?;
    } else if !append_styles(source, &new.file(), &css)? {
        return Ok(None);
    }
    Ok(Some(new))
}
fn append_styles(src: &Path, dest: &Path, css: &str) -> io::Result<bool> {
    use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
    let mut input = ZipArchive::new(fs::File::open(src)?)?;
    if input.index_for_name("META-INF/signatures.xml").is_some() {
        return Ok(false);
    }
    fn xml(z: &mut ZipArchive<fs::File>, name: &str) -> io::Result<String> {
        let mut buf = Vec::new();
        z.by_name(name)?.read_to_end(&mut buf)?;
        bindery_formats::decode_xml_text(&buf, name).map_err(io::Error::other)
    }
    let container = xml(&mut input, "META-INF/container.xml")?;
    let c = bindery_formats::xml::Document::parse(&container).map_err(io::Error::other)?;
    let opf = c
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .ok_or_else(|| io::Error::other("EPUB has no rootfile"))?;
    let text = xml(&mut input, opf)?;
    let doc = bindery_formats::xml::Document::parse(&text).map_err(io::Error::other)?;
    let mut selected = HashSet::new();
    for node in doc.descendants().filter(|n| {
        n.has_tag_name("item")
            && n.parent().is_some_and(|p| p.has_tag_name("manifest"))
            && matches!(
                n.attribute("media-type"),
                Some("text/css" | "text/x-oeb1-css")
            )
    }) {
        let Some(href) = node.attribute("href") else {
            continue;
        };
        let mut path = Path::new(opf).parent().unwrap_or(Path::new("")).to_owned();
        let decoded = percent_encoding::percent_decode_str(href)
            .decode_utf8()
            .map_err(io::Error::other)?;
        for c in Path::new(decoded.as_ref()).components() {
            match c {
                Component::Normal(s) => path.push(s),
                Component::ParentDir if path.pop() => (),
                Component::CurDir => (),
                _ => return Err(io::Error::other("Invalid EPUB stylesheet path")),
            }
        }
        selected.insert(path.to_string_lossy().replace('\\', "/"));
    }
    if selected.is_empty() {
        return Ok(false);
    }
    let mut out = ZipWriter::new(fs::File::create(dest)?);
    for i in 0..input.len() {
        let mut entry = input.by_index(i)?;
        let name = entry.name()?.into_owned();
        if selected.contains(&name) {
            let mut old_bytes = Vec::new();
            entry.read_to_end(&mut old_bytes)?;
            let old = String::from_utf8_lossy(&old_bytes);
            let options = SimpleFileOptions::default().compression_method(entry.compression());
            out.start_file(name, options)?;
            out.write_all(bindery_formats::kobo_css_overrides(&old, css, false).as_bytes())?;
            out.write_all(b"\n\n")?;
            out.write_all(css.as_bytes())?;
            out.write_all(b"\n")?;
        } else {
            out.raw_copy_file(entry)?;
        }
    }
    out.finish()?.sync_all()?;
    Ok(true)
}

pub(super) fn after_send(
    root: &Path,
    rel: &Path,
    profile: &Profile,
    slot: Storage,
    size: u64,
    config: &Value,
) -> io::Result<()> {
    let main = if slot == Storage::Main {
        root
    } else if let Some(main) = profile.main_storage.as_deref() {
        main
    } else {
        return Ok(());
    };
    let db_dir = main.join(".kobo");
    let path = db_dir.join("KoboReader.sqlite");
    if !db_dir
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_dir())
        || !path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
    {
        return Ok(());
    }
    let mut db = crate::folder::open_sqlite(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(io::Error::other)?;
    let ver: i64 = db
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .map_err(io::Error::other)?;
    if ver < 53 {
        return Ok(());
    }
    let id = format!(
        "file:///mnt/{}/{}",
        if slot == Storage::Main {
            "onboard"
        } else {
            "sd"
        },
        rel.to_string_lossy().replace('\\', "/")
    );
    let size = i64::try_from(size).map_err(io::Error::other)?;
    let tx = db.transaction().map_err(io::Error::other)?;
    tx.execute(
        "DELETE FROM content WHERE ContentID=? AND Accessibility=1 AND IsDownloaded IN ('false',0)",
        [&id],
    )
    .map_err(io::Error::other)?;
    if config["override_kobo_replace_existing"]
        .as_bool()
        .unwrap_or(true)
    {
        tx.execute("UPDATE content SET ___FileSize=? WHERE ContentID=? AND ContentType=6 AND CAST(___FileSize AS INTEGER)<>?",rusqlite::params![size,id,size]).map_err(io::Error::other)?;
    }
    tx.commit().map_err(io::Error::other)?;
    if config["upload_covers"] != true {
        let version = version_info(main);
        let fields: Vec<_> = version.trim().split(',').collect();
        let (full, tolino) = screen(profile.usb_product, fields.last().copied().unwrap_or(""));
        let fw = fields
            .get(2)
            .copied()
            .unwrap_or("")
            .split('.')
            .filter_map(|s| s.parse::<u32>().ok())
            .collect::<Vec<_>>();
        let tree = !tolino && fw.as_slice() >= &[2, 9, 0][..];
        let card = slot != Storage::Main && ver >= 77 && fw.as_slice() >= &[2, 4, 1][..];
        let (base, prefix) = if card {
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
                if tree || tolino {
                    ".kobo-images"
                } else {
                    ".kobo/images"
                },
            )
        };
        let name = image_id(&id, tolino, ver);
        let mut names = vec![name.clone()];
        if tolino && ver >= 191 {
            names.push(image_id(&id, true, 191));
            names.push(image_id(&id, false, ver));
        }
        for name in names {
            let mut dir = PathBuf::from(prefix);
            if tree {
                let h = kobo_covers::image_hash(&name);
                dir.push((h & 255).to_string());
                dir.push(((h >> 8) & 255).to_string());
            }
            let Some(dir) = crate::kindle::subdir(base, &dir, false)? else {
                continue;
            };
            let suffixes = kobo_covers::touch_images(full, tolino, 0)
                .into_iter()
                .map(|(s, _)| s)
                .chain((!tolino).then_some(" - AndroidBookLoadTablet_Aspect.parsed"));
            for suffix in suffixes {
                let file = dir.join(format!("{name}{suffix}"));
                if file
                    .symlink_metadata()
                    .is_ok_and(|m| m.file_type().is_file())
                {
                    fs::remove_file(file)?;
                }
            }
            if tree {
                let _ = fs::remove_dir(&dir);
                if let Some(p) = dir.parent() {
                    let _ = fs::remove_dir(p);
                }
            }
        }
    }
    Ok(())
}
