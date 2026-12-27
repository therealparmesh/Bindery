//! KOBOTOUCH.upload_books preparation and post-transfer firmware updates.
use crate::folder::{
    self, Profile, Storage, TransferBook, nullable_bool_false, nullable_bool_true, nullable_text,
};
use crate::kobo_covers::{self, image_id, screen};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn flex_u32<'de, D: serde::Deserializer<'de>>(d: D, default: u32) -> Result<u32, D::Error> {
    let val = <Option<Value> as serde::Deserialize>::deserialize(d)?;
    let parse_f64 = |f: f64| -> Option<u32> {
        (f.is_finite() && f >= 0.0 && f <= f64::from(u32::MAX)).then_some(f.round() as u32)
    };
    let parsed = match val {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|u| u32::try_from(u).ok())
            .or_else(|| n.as_f64().and_then(parse_f64)),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            trimmed
                .parse::<u32>()
                .ok()
                .or_else(|| trimmed.parse::<f64>().ok().and_then(parse_f64))
        }
        _ => None,
    };
    Ok(parsed.unwrap_or(default))
}

fn hyphenation_min_chars_de<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    flex_u32(d, 6)
}
fn hyphenation_min_chars_edge_de<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    flex_u32(d, 3)
}
fn hyphenation_limit_lines_de<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    flex_u32(d, 2)
}

#[derive(Clone, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "nullable_bool_true")]
    pub kepubify: bool,
    #[serde(deserialize_with = "nullable_text")]
    pub template_for_kepubify: String,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub modify_css: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub affect_hyphenation: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub disable_hyphenation: bool,
    #[serde(deserialize_with = "hyphenation_min_chars_de")]
    pub hyphenation_min_chars: u32,
    #[serde(deserialize_with = "hyphenation_min_chars_edge_de")]
    pub hyphenation_min_chars_before: u32,
    #[serde(deserialize_with = "hyphenation_min_chars_edge_de")]
    pub hyphenation_min_chars_after: u32,
    #[serde(deserialize_with = "hyphenation_limit_lines_de")]
    pub hyphenation_limit_lines: u32,
    #[serde(deserialize_with = "nullable_per_device_css")]
    pub per_device_css: String,
}
fn nullable_per_device_css<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let val = <Option<Value> as serde::Deserialize>::deserialize(d)?;
    match val {
        None | Some(Value::Null) => Ok("{}".into()),
        Some(Value::String(s)) => {
            let trimmed = s.trim_start_matches('\u{FEFF}');
            if trimmed.trim().is_empty() {
                Ok("{}".into())
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Some(Value::Object(map)) => Ok(Value::Object(map).to_string()),
        Some(other) => Err(serde::de::Error::custom(format!(
            "invalid per_device_css value: {other}"
        ))),
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            kepubify: true,
            template_for_kepubify: String::new(),
            modify_css: false,
            affect_hyphenation: false,
            disable_hyphenation: false,
            hyphenation_min_chars: 6,
            hyphenation_min_chars_before: 3,
            hyphenation_min_chars_after: 3,
            hyphenation_limit_lines: 2,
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
            let mut values = v.clone();
            crate::kobo_catalogue::migrate_kte_options(&mut values);
            serde_json::from_value(values).map_err(io::Error::other)
        }
    }
    pub fn load() -> io::Result<Self> {
        Self::from_config(&folder::config_file(Self::FILE)?)
    }
    pub fn set_kepubify(enabled: bool) -> io::Result<()> {
        folder::edit_config_json(Self::FILE, |dst| {
            dst.insert("kepubify".into(), Value::Bool(enabled));
            Ok(())
        })
    }

    fn hyphenation(&self) -> String {
        if !self.affect_hyphenation {
            return String::new();
        }
        let disable = "-webkit-hyphens: none !important; hyphens: none !important;";
        if self.disable_hyphenation {
            return format!("* {{ {disable} }}");
        }
        let chars = self.hyphenation_min_chars;
        if chars == 0 {
            return String::new();
        }
        let before = self.hyphenation_min_chars_before;
        let after = self.hyphenation_min_chars_after;
        let lines = if self.hyphenation_limit_lines == 0 {
            "no-limit".to_owned()
        } else {
            self.hyphenation_limit_lines.to_string()
        };
        format!(
            "* {{
    -webkit-hyphens: auto;
    -webkit-hyphenate-limit-after: {after};
    -webkit-hyphenate-limit-before: {before};
    -webkit-hyphenate-limit-chars: {chars} {before} {after};
    -webkit-hyphenate-limit-lines: {lines};
    hyphens: auto;
    hyphenate-limit-chars: {chars} {before} {after};
    hyphenate-limit-lines: {lines};
    hyphenate-limit-last: page;
}}
h1, h2, h3, h4, h5, h6, td {{ {disable} }}"
        )
    }
}

// Calibre selects CSS independently of the marketing name and screen size.
#[doc(hidden)]
pub fn effective_product(product: u16, main: Option<&Path>) -> u16 {
    css_product(product, main).0
}

fn css_product(product: u16, main: Option<&Path>) -> (u16, Option<u16>) {
    let Some(main) = main.filter(|_| product == 0x4237) else {
        return (product, None);
    };
    let version = kobo_covers::KoboVersion::read(main);
    let model = version.model.as_str();
    if model.ends_with("690") {
        // Earlier Rust builds used the dedicated Vision Color ID on shared USB hardware.
        return (product, Some(0x5237));
    }
    let pid = [
        ("391", 0x4239),
        ("393", 0x4238),
        ("691", 0x5239),
        ("693", 0x5238),
    ]
    .into_iter()
    .find_map(|(suffix, product)| model.ends_with(suffix).then_some(product))
    .unwrap_or(product);
    (pid, None)
}
fn css_for(main: Option<&Path>, product: u16, prefs: &Settings) -> io::Result<String> {
    if !prefs.modify_css {
        return Ok(String::new());
    }
    let mut all = Vec::new();
    let (pid, fallback) = css_product(product, main);
    if let Some(main) = main {
        let extra = main.join("kobo_extra.css");
        if extra
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        {
            let raw = fs::read(extra)?;
            let extra_css = String::from_utf8_lossy(folder::strip_utf8_bom(&raw));
            if !extra_css.is_empty() {
                all.push(extra_css.into_owned());
            }
        }
    }
    let per_device = prefs.per_device_css.trim_start_matches('\u{FEFF}');
    let css: std::collections::BTreeMap<String, String> =
        serde_json::from_str(if per_device.trim().is_empty() {
            "{}"
        } else {
            per_device
        })
        .map_err(io::Error::other)?;
    let specific = css
        .get(&format!("pid={pid}"))
        .or_else(|| fallback.and_then(|old| css.get(&format!("pid={old}"))));
    for style in [css.get("pid=-1"), specific].into_iter().flatten() {
        let style = style.trim_start_matches('\u{FEFF}');
        if !style.is_empty() {
            all.push(style.to_owned());
        }
    }
    Ok(all.join("\n\n"))
}

pub(super) struct Copy {
    dir: tempfile::TempDir,
    pub kepub: bool,
    output_kepub: bool,
}
impl Copy {
    pub(super) fn file(&self) -> PathBuf {
        self.dir.path().join(if self.output_kepub {
            "send.kepub"
        } else {
            "send.epub"
        })
    }
}
fn condition_matches(template: &str, book: &TransferBook) -> bool {
    // The desktop supplies this name before the driver applies its save template.
    let mut data = book.template_metadata().into_owned();
    if let Some(rating) = data["rating"].as_f64().filter(|r| r.is_finite()) {
        data["rating"] = serde_json::json!(rating / 2.0);
    }
    let title = data["title"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let authors = book.formatted_authors();
    let authors = if authors.is_empty() {
        "Unknown"
    } else {
        &authors
    };
    let prefix = folder::device_component(&format!("{title} - {authors}"));
    let id = data["application_id"].as_i64().unwrap_or_default();
    data["kte_calibre_name"] = Value::String(format!("{prefix}_{id}.{}", book.format));
    // SafeFormat returns a nonempty error string, so stock proceeds with conversion.
    let Ok(result) = crate::kobo_metadata::render_template_with_globals(
        template,
        &data,
        Some(&book.stored),
        None,
    ) else {
        return true;
    };
    !matches!(
        result.trim().to_lowercase().as_str(),
        "" | "false" | "0" | "no"
    )
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn css_cleanup_flags(extra_css: &str) -> (bool, bool) {
    static AT_PAGE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)@page(?:[^a-z0-9_-]|$)").unwrap());
    static WIDOWS_ORPHANS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|[;{\s])(?:widows|orphans)\s*:").unwrap()
    });
    if extra_css.trim().is_empty() {
        return (false, false);
    }
    let clean = strip_css_comments(extra_css);
    (AT_PAGE.is_match(&clean), WIDOWS_ORPHANS.is_match(&clean))
}

fn kepub_prefer_justification() -> bool {
    let Some(dir) = bindery_catalogue::preferences::config_dir() else {
        return false;
    };
    let Ok(bytes) = fs::read(dir.join("conversion").join("kepub_output.py")) else {
        return false;
    };
    bindery_catalogue::conversion_preferences::decode_recommendations(&bytes)
        .ok()
        .and_then(|map| {
            map.get("kepub_prefer_justification")
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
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
    let convert = book.format == "epub"
        && prefs.kepubify
        && !kobo_covers::is_tolino(product, main)
        && (prefs.template_for_kepubify.is_empty()
            || condition_matches(&prefs.template_for_kepubify, book));
    let extra_css = css_for(main, product, &prefs)?;
    let (remove_at_page_rules, remove_widows_and_orphans) = css_cleanup_flags(&extra_css);
    let mut css = extra_css;
    if convert {
        let hyphens = prefs.hyphenation();
        if !hyphens.is_empty() {
            css = if css.is_empty() {
                hyphens
            } else {
                format!("{hyphens}\n\n{css}")
            };
        }
    }
    if !convert && css.trim().is_empty() {
        return Ok(None);
    }
    if bindery_formats::epub_has_encrypted_content(source).map_err(io::Error::other)? {
        return Ok(None);
    }
    if !convert
        && fs::File::open(source)
            .ok()
            .and_then(|f| zip::ZipArchive::new(f).ok())
            .is_some_and(|a| a.index_for_name("META-INF/signatures.xml").is_some())
    {
        return Ok(None);
    }
    let new = Copy {
        dir: tempfile::tempdir()?,
        kepub: convert,
        output_kepub: convert || book.format == "kepub",
    };
    if convert {
        let opts = bindery_formats::ConvertOptions {
            extra_css: (!css.trim().is_empty()).then_some(css),
            remove_at_page_rules,
            remove_widows_and_orphans,
            kepub_prefer_justification: kepub_prefer_justification(),
            ..Default::default()
        };
        bindery_formats::convert_with_options(source, &new.file(), &opts)
            .map_err(io::Error::other)?;
    } else {
        let dest = new.file();
        fs::copy(source, &dest)?;
        bindery_formats::patch_epub_css(
            &dest,
            &css,
            remove_at_page_rules,
            remove_widows_and_orphans,
        )
        .map_err(io::Error::other)?;
    }
    Ok(Some(new))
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
        root.canonicalize()?
    } else if let Some(main) = profile.main_storage.as_deref() {
        main.canonicalize()?
    } else {
        return Ok(());
    };
    if !crate::kobo_db::present(&main)? {
        return Ok(());
    }
    let mut db = crate::kobo_db::write(&main)?;
    let (tx, ctx) = crate::kobo_db::begin_write(&mut db, &main)?;
    if !ctx.supports_touch_writes(config, false) {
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
    if crate::device_db::has(&tx, "content", "ContentID").map_err(crate::kobo_db::map_error)?
        && crate::device_db::has(&tx, "content", "Accessibility")
            .map_err(crate::kobo_db::map_error)?
        && crate::device_db::has(&tx, "content", "IsDownloaded")
            .map_err(crate::kobo_db::map_error)?
    {
        tx.execute(
            "DELETE FROM content WHERE ContentID=? AND Accessibility=1 AND lower(CAST(IsDownloaded AS TEXT)) IN ('false','0')",
            [&id],
        )
        .map_err(crate::kobo_db::map_error)?;
    }
    if crate::kobo_catalogue::json_bool(&config["override_kobo_replace_existing"]).unwrap_or(true)
        && crate::device_db::has(&tx, "content", "ContentID").map_err(crate::kobo_db::map_error)?
        && crate::device_db::has(&tx, "content", "ContentType")
            .map_err(crate::kobo_db::map_error)?
        && crate::device_db::has(&tx, "content", "___FileSize")
            .map_err(crate::kobo_db::map_error)?
    {
        tx.execute(
            "UPDATE content SET ___FileSize=?1 WHERE ContentID=?2 AND ContentType=6 AND CAST(___FileSize AS INTEGER) IS NOT ?1",
            rusqlite::params![size, id],
        )
        .map_err(crate::kobo_db::map_error)?;
    }
    tx.commit().map_err(crate::kobo_db::map_error)?;
    if !crate::kobo_catalogue::json_bool(&config["upload_covers"]).unwrap_or(false) {
        let (_, tolino) = screen(profile.usb_product, &ctx.version.model);
        let fw = ctx.version.firmware.as_slice();
        let card = slot != Storage::Main && ctx.db_version >= 77 && fw >= &[2, 4, 1][..];
        let name = image_id(&id, tolino, ctx.db_version);
        kobo_covers::remove_cached_covers(&main, card.then_some(root), &name, tolino)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, io::Read};
    use zip::ZipArchive;

    #[test]
    fn vision_color_uses_stock_shared_css_and_preserves_older_preferences() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path();
        fs::create_dir(main.join(".kobo")).unwrap();
        fs::write(main.join(".kobo/version"), "serial,build,version,690").unwrap();
        let mut prefs = Settings {
            modify_css: true,
            per_device_css: r#"{"pid=-1":"global","pid=21047":"legacy"}"#.into(),
            ..Default::default()
        };
        assert_eq!(
            css_for(Some(main), 0x4237, &prefs).unwrap(),
            "global\n\nlegacy"
        );
        prefs.per_device_css = r#"{"pid=16951":"stock","pid=21047":"legacy"}"#.into();
        assert_eq!(css_for(Some(main), 0x4237, &prefs).unwrap(), "stock");
        assert_eq!(css_for(Some(main), 0x5237, &prefs).unwrap(), "legacy");
    }

    #[test]
    fn conversion_condition_uses_the_original_upload_name_without_changing_metadata() {
        let book = TransferBook {
            file: PathBuf::new(),
            format: "epub".into(),
            metadata: serde_json::json!({"title":"Test: Book", "authors":["Ada", "Bob"], "application_id":42}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let condition = "program: if field('kte_calibre_name') == 'Test_ Book - Ada & Bob_42.epub' then 'no' else 'yes' fi";
        assert!(!condition_matches(condition, &book));
        assert!(book.metadata.get("kte_calibre_name").is_none());
        assert!(condition_matches("program: bad('x')", &book));
        assert!(!condition_matches("  FALSE  ", &book));
    }

    #[test]
    fn conversion_condition_evaluates_rating_on_five_star_scale() {
        let book = TransferBook {
            file: PathBuf::new(),
            format: "epub".into(),
            metadata: serde_json::json!({
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "rating": 6
            }),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        assert!(!condition_matches(
            "program: if field('rating') >=# 4 then 'yes' else 'no' fi",
            &book,
        ));
        assert!(condition_matches(
            "program: if field('rating') ==# 3 then 'yes' else 'no' fi",
            &book,
        ));
        assert!(condition_matches(
            "program: if rating_to_stars(field('rating')) == '★★★' then 'yes' else 'no' fi",
            &book,
        ));
        assert_eq!(book.metadata["rating"], 6);
    }

    #[test]
    fn prepare_still_modifies_css_when_template_for_kepubify_declines() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Kobo");
        fs::create_dir_all(&main).unwrap();
        let marker = "body { color: #123456; }";
        fs::write(main.join("kobo_extra.css"), marker).unwrap();
        let source = dir.path().join("harbour.epub");
        fs::write(
            &source,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let book = TransferBook {
            file: source.clone(),
            format: "epub".into(),
            metadata: serde_json::json!({"title": "Harbour Ledger", "authors": ["Ada"]}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let settings = serde_json::json!({
            "kepubify": true,
            "template_for_kepubify": "no",
            "modify_css": true
        });
        let prepared = prepare(Some(&main), 0x4234, &settings, &book, &source)
            .unwrap()
            .expect("plain EPUB should still receive extra_css when kepubify is declined");
        assert!(!prepared.kepub);
        assert_eq!(
            prepared.file().extension().and_then(|s| s.to_str()),
            Some("epub")
        );
        let mut archive = ZipArchive::new(File::open(prepared.file()).unwrap()).unwrap();
        let mut found = false;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let mut text = String::new();
            if entry.read_to_string(&mut text).is_ok() && text.contains(marker) {
                found = true;
                break;
            }
        }
        assert!(found, "expected extra_css marker in styled plain EPUB");

        let no_css = serde_json::json!({
            "kepubify": true,
            "template_for_kepubify": "no",
            "modify_css": false
        });
        assert!(
            prepare(Some(&main), 0x4234, &no_css, &book, &source)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn after_send_skips_unsupported_dbversion_and_rejects_symlink_db() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (999);
             CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Accessibility INTEGER, IsDownloaded TEXT, ___FileSize INTEGER);
             INSERT INTO content VALUES ('file:///mnt/onboard/Dune.epub', 6, -1, 'true', 100);",
        )
        .unwrap();
        drop(conn);

        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();
        let config = serde_json::json!({
            "override_kobo_replace_existing": true,
            "upload_covers": true,
            "support_newer_firmware": false,
        });
        after_send(
            &dev,
            Path::new("Dune.epub"),
            &profile,
            Storage::Main,
            999,
            &config,
        )
        .unwrap();

        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let size: i64 = conn
            .query_row(
                "SELECT ___FileSize FROM content WHERE ContentID = 'file:///mnt/onboard/Dune.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(size, 100, "unsupported dbversion must not be mutated");
        conn.execute("UPDATE dbversion SET version=52", []).unwrap();
        after_send(
            &dev,
            Path::new("Dune.epub"),
            &profile,
            Storage::Main,
            999,
            &config,
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT ___FileSize FROM content", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            100,
            "dbversion < 53 must not be mutated"
        );
        conn.execute("UPDATE dbversion SET version=200", [])
            .unwrap();
        fs::write(dev.join(".kobo/version"), "N418,1.0,6.1.0,1,1,389").unwrap();
        after_send(
            &dev,
            Path::new("Dune.epub"),
            &profile,
            Storage::Main,
            999,
            &config,
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT ___FileSize FROM content", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            100
        );
        drop(conn);

        let allow_config = serde_json::json!({
            "override_kobo_replace_existing": true,
            "upload_covers": true,
            "support_newer_firmware": true,
        });
        after_send(
            &dev,
            Path::new("Dune.epub"),
            &profile,
            Storage::Main,
            999,
            &allow_config,
        )
        .unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let updated_size: i64 = conn
            .query_row(
                "SELECT ___FileSize FROM content WHERE ContentID = 'file:///mnt/onboard/Dune.epub'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(updated_size, 999);
        conn.execute("UPDATE content SET ___FileSize=NULL", [])
            .unwrap();
        after_send(
            &dev,
            Path::new("Dune.epub"),
            &profile,
            Storage::Main,
            1001,
            &allow_config,
        )
        .unwrap();
        let repaired: i64 = conn
            .query_row("SELECT ___FileSize FROM content", [], |row| row.get(0))
            .unwrap();
        assert_eq!(repaired, 1001);
        drop(conn);

        #[cfg(unix)]
        {
            let link_dev = dir.path().join("SymlinkKobo");
            fs::create_dir_all(link_dev.join(".kobo")).unwrap();
            std::os::unix::fs::symlink(&db_path, link_dev.join(".kobo/KoboReader.sqlite")).unwrap();
            assert!(
                after_send(
                    &link_dev,
                    Path::new("Dune.epub"),
                    &profile,
                    Storage::Main,
                    123,
                    &allow_config,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn template_for_kepubify_rating_is_false_for_unrated_book() {
        let make_book = |rating: f64| TransferBook {
            file: PathBuf::from("book.epub"),
            format: "epub".into(),
            metadata: serde_json::json!({
                "title": "Dune",
                "authors": ["Frank Herbert"],
                "rating": rating
            }),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        assert!(!condition_matches("{rating}", &make_book(0.0)));
        assert!(condition_matches("{rating}", &make_book(6.0)));
    }

    #[test]
    fn after_send_clears_text_and_mixed_case_tombstones() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             INSERT INTO dbversion VALUES (175);
             CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Accessibility INTEGER, IsDownloaded TEXT, ___FileSize INTEGER);
             INSERT INTO content VALUES
                 ('file:///mnt/onboard/Zero.epub', 6, 1, '0', 100),
                 ('file:///mnt/onboard/False.epub', 6, 1, 'False', 100);",
        )
        .unwrap();
        drop(conn);
        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();
        let config = serde_json::json!({"upload_covers": true});
        after_send(
            &dev,
            Path::new("Zero.epub"),
            &profile,
            Storage::Main,
            200,
            &config,
        )
        .unwrap();
        after_send(
            &dev,
            Path::new("False.epub"),
            &profile,
            Storage::Main,
            200,
            &config,
        )
        .unwrap();
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let remaining: i64 = conn
            .query_row("SELECT count(*) FROM content", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn css_cleanup_flags_detects_at_page_widows_and_orphans_ignoring_comments() {
        assert_eq!(css_cleanup_flags(""), (false, false));
        assert_eq!(css_cleanup_flags("body { color: black; }"), (false, false));
        assert_eq!(
            css_cleanup_flags("/* @page { margin: 0; } widows: 1; */ .widows-fix { color: red; }"),
            (false, false)
        );
        assert_eq!(css_cleanup_flags("@PAGE { margin: 5pt; }"), (true, false));
        assert_eq!(css_cleanup_flags("p { orphans : 2; }"), (false, true));
        assert_eq!(
            css_cleanup_flags("@page :first { margin: 0; } body { WIDOWS: 1; }"),
            (true, true)
        );
    }

    #[test]
    fn prepare_strips_at_page_widows_orphans_and_applies_kepub_prefer_justification() {
        folder::run_in_isolated_config(
            "kobo_send::tests::prepare_strips_at_page_widows_orphans_and_applies_kepub_prefer_justification",
            "BINDERY_KOBO_CSS_JUSTIFY_CHILD",
            |cfg| {
                fs::create_dir_all(cfg.join("conversion")).unwrap();
                fs::write(
                    cfg.join("conversion/kepub_output.py"),
                    br#"json:{"kepub_prefer_justification": true}"#,
                )
                .unwrap();

                let dir = tempfile::tempdir().unwrap();
                let source = dir.path().join("styled.epub");
                // Create an EPUB containing existing @page and widows/orphans declarations.
                let txt = dir.path().join("src.txt");
                fs::write(&txt, "Paragraph one.\n\nParagraph two.").unwrap();
                bindery_formats::convert_with_options(
                    &txt,
                    &source,
                    &bindery_formats::ConvertOptions {
                        extra_css: Some(
                            "@page { margin: 99pt; } p { widows: 9; orphans: 8; color: navy; }"
                                .into(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();

                let main = dir.path().join("Kobo");
                fs::create_dir_all(&main).unwrap();
                fs::write(main.join("kobo_extra.css"), "@PAGE { margin: 3pt; }").unwrap();

                let book = TransferBook {
                    file: source.clone(),
                    format: "epub".into(),
                    metadata: serde_json::json!({"title": "Styled", "authors": ["Ada"]}),
                    plugboards: Value::Null,
                    stored: Default::default(),
                    template_fields: Default::default(),
                };
                let settings = serde_json::json!({
                    "kepubify": true,
                    "modify_css": true,
                    "per_device_css": r#"{"pid=-1":"body { widows: 1; orphans: 1; }"}"#
                });
                let prepared = prepare(Some(&main), 0x4234, &settings, &book, &source)
                    .unwrap()
                    .expect("expected converted kepub");
                assert!(prepared.kepub);

                let mut archive = ZipArchive::new(File::open(prepared.file()).unwrap()).unwrap();
                let mut combined = String::new();
                for i in 0..archive.len() {
                    let mut entry = archive.by_index(i).unwrap();
                    let mut text = String::new();
                    if entry.read_to_string(&mut text).is_ok() {
                        combined.push_str(&text);
                        combined.push('\n');
                    }
                }
                assert!(
                    !combined.contains("margin: 99pt"),
                    "old @page rule must be stripped when extra CSS defines @page"
                );
                assert!(
                    !combined.contains("widows: 9") && !combined.contains("orphans: 8"),
                    "old widows/orphans must be stripped when extra CSS defines them"
                );
                assert!(
                    combined.contains("margin: 3pt"),
                    "user extra CSS @page rule must be appended"
                );
                assert!(
                    combined.contains("widows: 1") && combined.contains("orphans: 1"),
                    "user extra CSS widows/orphans must be appended"
                );
                assert!(
                    combined.contains("text-align: justify"),
                    "kepub_prefer_justification from conversion/kepub_output.py must be applied"
                );
            },
        );
    }

    #[test]
    fn prepare_plain_epub_patches_css_in_place_preserving_non_css_entries_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Kobo");
        fs::create_dir_all(&main).unwrap();
        fs::write(main.join("kobo_extra.css"), "@page { margin: 2pt; }").unwrap();

        let source = dir.path().join("harbour.epub");
        let original_bytes = include_bytes!("../../formats/tests/fixtures/harbour.epub");
        fs::write(&source, original_bytes).unwrap();

        let book = TransferBook {
            file: source.clone(),
            format: "epub".into(),
            metadata: serde_json::json!({"title": "Harbour Ledger", "authors": ["Ada"]}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        let settings = serde_json::json!({
            "kepubify": false,
            "modify_css": true,
            "per_device_css": r#"{"pid=-1":"body { widows: 1; orphans: 1; }"}"#
        });
        let prepared = prepare(Some(&main), 0x4234, &settings, &book, &source)
            .unwrap()
            .expect("plain EPUB should be patched in-place");
        assert!(!prepared.kepub);
        assert_eq!(fs::read(&source).unwrap(), original_bytes);

        let mut src_zip = ZipArchive::new(File::open(&source).unwrap()).unwrap();
        let mut dst_zip = ZipArchive::new(File::open(prepared.file()).unwrap()).unwrap();
        assert_eq!(src_zip.len(), dst_zip.len());

        let mut patched_css = std::collections::BTreeMap::new();
        for i in 0..src_zip.len() {
            let mut s_entry = src_zip.by_index(i).unwrap();
            let name = s_entry.name().unwrap().into_owned();
            let mut s_bytes = Vec::new();
            s_entry.read_to_end(&mut s_bytes).unwrap();
            let mut d_entry = dst_zip.by_name(&name).unwrap();
            let mut d_bytes = Vec::new();
            d_entry.read_to_end(&mut d_bytes).unwrap();
            if name.ends_with(".css") {
                patched_css.insert(name, String::from_utf8(d_bytes).unwrap());
            } else {
                assert_eq!(
                    d_bytes, s_bytes,
                    "non-CSS entry {name} must stay byte-identical"
                );
            }
        }
        let page_css = patched_css
            .get("page_styles.css")
            .expect("page_styles.css present");
        assert!(
            !page_css.contains("margin-bottom: 5pt"),
            "old @page rule must be stripped: {page_css}"
        );
        assert!(
            page_css.contains("@page { margin: 2pt; }"),
            "kobo_extra.css must be appended: {page_css}"
        );
        assert!(
            page_css.contains("widows: 1; orphans: 1;"),
            "per_device_css must be appended: {page_css}"
        );
        let style_css = patched_css
            .get("stylesheet.css")
            .expect("stylesheet.css present");
        assert!(style_css.contains("@page { margin: 2pt; }"));
        assert!(style_css.contains("widows: 1; orphans: 1;"));
    }

    #[test]
    fn after_send_handles_pre_filesize_schema_and_empty_dbversion() {
        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("Kobo");
        fs::create_dir_all(dev.join(".kobo")).unwrap();
        fs::write(
            dev.join(".kobo/version"),
            "N418,4.1.15,4.38.21908,4.1.15,4.1.15,00000000-0000-0000-0000-000000000387",
        )
        .unwrap();
        let db_path = dev.join(".kobo/KoboReader.sqlite");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE dbversion (version INTEGER);
             CREATE TABLE content (ContentID TEXT, ContentType INTEGER, Accessibility INTEGER, IsDownloaded TEXT);
             INSERT INTO content VALUES ('file:///mnt/onboard/Old.epub', 6, 1, 'false');",
        )
        .unwrap();
        drop(conn);

        let profile = crate::DRIVERS
            .iter()
            .find_map(|d| d.profile.as_ref().filter(|p| p.config == "KOBOTOUCH"))
            .unwrap()
            .clone();

        // 0-row dbversion skips cleanly without error.
        after_send(
            &dev,
            Path::new("Old.epub"),
            &profile,
            Storage::Main,
            1234,
            &serde_json::json!({}),
        )
        .unwrap();

        // Pre-___FileSize schema (dbversion=75): deletes tombstone and cleans cached covers.
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("INSERT INTO dbversion VALUES (75)", [])
            .unwrap();
        drop(conn);

        let content_id = "file:///mnt/onboard/Old.epub";
        let img = image_id(content_id, false, 75);
        let cover_dir = dev.join(".kobo-images");
        fs::create_dir_all(&cover_dir).unwrap();
        let stale_cover = cover_dir.join(format!("{img} - N3_FULL.parsed"));
        fs::write(&stale_cover, b"stale").unwrap();

        // Integer upload_covers: 1 preserves covers instead of deleting them.
        after_send(
            &dev,
            Path::new("Old.epub"),
            &profile,
            Storage::Main,
            1234,
            &serde_json::json!({"upload_covers": 1}),
        )
        .unwrap();
        assert!(
            stale_cover.exists(),
            "upload_covers: 1 must not delete cached cover"
        );
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let remaining: i64 = conn
            .query_row("SELECT count(*) FROM content", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            remaining, 0,
            "tombstone must be deleted even without ___FileSize column"
        );
        drop(conn);

        // upload_covers: 0 cleans up cached cover files cleanly.
        after_send(
            &dev,
            Path::new("Old.epub"),
            &profile,
            Storage::Main,
            1234,
            &serde_json::json!({"upload_covers": 0}),
        )
        .unwrap();
        assert!(
            !stale_cover.exists(),
            "upload_covers: 0 must remove stale cached cover"
        );
    }

    #[test]
    fn settings_maps_legacy_kte_keys_and_flexible_numbers_and_int_bools() {
        // Legacy KOBOTOUCHEXTENDED extra_features -> kepubify when kepubify absent.
        let s = Settings::from_config(&serde_json::json!({"extra_features": false})).unwrap();
        assert!(!s.kepubify);
        let s = Settings::from_config(&serde_json::json!({"extra_features": 0})).unwrap();
        assert!(!s.kepubify);
        let s =
            Settings::from_config(&serde_json::json!({"extra_features": false, "kepubify": true}))
                .unwrap();
        assert!(s.kepubify);

        // Legacy KOBOTOUCHEXTENDED hyphenate -> affect_hyphenation.
        let s = Settings::from_config(&serde_json::json!({"hyphenate": true})).unwrap();
        assert!(s.affect_hyphenation);
        assert!(s.hyphenation().contains("-webkit-hyphens: auto;"));

        // Standalone disable_hyphenation: true works without affect_hyphenation: true.
        for cfg in [
            serde_json::json!({"disable_hyphenation": true}),
            serde_json::json!({"disable_hyphenation": 1}),
            serde_json::json!({"hyphenate": false, "disable_hyphenation": true}),
        ] {
            let s = Settings::from_config(&cfg).unwrap();
            assert!(s.affect_hyphenation && s.disable_hyphenation, "{cfg}");
            assert!(
                s.hyphenation()
                    .contains("-webkit-hyphens: none !important;"),
                "{cfg}"
            );
        }

        // Explicit modern affect_hyphenation: false still disables hyphenation CSS.
        let s = Settings::from_config(
            &serde_json::json!({"affect_hyphenation": false, "disable_hyphenation": true}),
        )
        .unwrap();
        assert!(!s.affect_hyphenation);
        assert!(s.hyphenation().is_empty());

        // Int/float/string/null hyphenation_* numeric fields and 0/1 booleans never fail.
        let s = Settings::from_config(&serde_json::json!({
            "kepubify": 0,
            "modify_css": 1,
            "affect_hyphenation": 1,
            "hyphenation_min_chars": "8",
            "hyphenation_min_chars_before": 4.0,
            "hyphenation_min_chars_after": "2.0",
            "hyphenation_limit_lines": null
        }))
        .unwrap();
        assert!(!s.kepubify);
        assert!(s.modify_css);
        assert!(s.affect_hyphenation);
        assert_eq!(s.hyphenation_min_chars, 8);
        assert_eq!(s.hyphenation_min_chars_before, 4);
        assert_eq!(s.hyphenation_min_chars_after, 2);
        assert_eq!(s.hyphenation_limit_lines, 2);
    }

    #[test]
    fn settings_load_falls_back_to_kobotouchextended_legacy_keys() {
        folder::run_in_isolated_config(
            "kobo_send::tests::settings_load_falls_back_to_kobotouchextended_legacy_keys",
            "BINDERY_KOBO_KTE_FALLBACK_CHILD",
            |cfg| {
                fs::write(
                    cfg.join("device_drivers_KOBOTOUCHEXTENDED.py.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "extra_features": false,
                        "hyphenate": true,
                        "hyphenation_min_chars": "7",
                        "modify_css": 1
                    }))
                    .unwrap(),
                )
                .unwrap();
                let loaded = Settings::load().unwrap();
                assert!(!loaded.kepubify);
                assert!(loaded.affect_hyphenation);
                assert!(loaded.modify_css);
                assert_eq!(loaded.hyphenation_min_chars, 7);
            },
        );
    }

    #[test]
    fn bom_in_kobo_extra_css_and_per_device_css_is_stripped() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("Kobo");
        fs::create_dir_all(&main).unwrap();

        // 1. BOM-only kobo_extra.css produces empty CSS and skips plain-EPUB patching.
        fs::write(main.join("kobo_extra.css"), b"\xEF\xBB\xBF").unwrap();
        let prefs = Settings {
            modify_css: true,
            kepubify: false,
            ..Default::default()
        };
        assert_eq!(css_for(Some(&main), 0x4234, &prefs).unwrap(), "");

        let source = dir.path().join("harbour.epub");
        fs::write(
            &source,
            include_bytes!("../../formats/tests/fixtures/harbour.epub"),
        )
        .unwrap();
        let book = TransferBook {
            file: source.clone(),
            format: "epub".into(),
            metadata: serde_json::json!({"title": "Harbour Ledger", "authors": ["Ada"]}),
            plugboards: Value::Null,
            stored: Default::default(),
            template_fields: Default::default(),
        };
        assert!(
            prepare(
                Some(&main),
                0x4234,
                &serde_json::json!({"kepubify": false, "modify_css": true}),
                &book,
                &source,
            )
            .unwrap()
            .is_none(),
            "BOM-only kobo_extra.css must not trigger EPUB modification"
        );

        // 2. BOM-prefixed kobo_extra.css and per_device_css strip U+FEFF so cleanup flags work.
        fs::write(
            main.join("kobo_extra.css"),
            b"\xEF\xBB\xBFwidows: 1; orphans: 1;",
        )
        .unwrap();
        let prefs_bom = Settings {
            modify_css: true,
            per_device_css: "\u{FEFF}{\"pid=-1\":\"\u{FEFF}@page { margin: 2pt; }\"}".into(),
            ..Default::default()
        };
        let combined = css_for(Some(&main), 0x4234, &prefs_bom).unwrap();
        assert!(
            !combined.contains('\u{FEFF}'),
            "BOM leaked into CSS: {combined:?}"
        );
        assert_eq!(combined, "widows: 1; orphans: 1;\n\n@page { margin: 2pt; }");
        assert_eq!(css_cleanup_flags(&combined), (true, true));
    }
}
