//! KOBOTOUCH.upload_books preparation and post-transfer firmware updates.
mod css;
use crate::folder::{
    self, Profile, Storage, TransferBook, nullable_bool_false, nullable_bool_true, nullable_text,
};
use crate::kobo_covers::{self, KoboVersion, image_id, screen};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use zip::{ZipArchive, ZipWriter};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_map: Option<Vec<String>>,
    #[serde(deserialize_with = "nullable_bool_true")]
    pub kepubify: bool,
    #[serde(deserialize_with = "nullable_text")]
    pub template_for_kepubify: String,
    #[serde(deserialize_with = "nullable_bool_true")]
    pub override_kobo_replace_existing: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub modify_css: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub affect_hyphenation: bool,
    #[serde(deserialize_with = "nullable_bool_false")]
    pub disable_hyphenation: bool,
    pub hyphenation_min_chars: u32,
    pub hyphenation_min_chars_before: u32,
    pub hyphenation_min_chars_after: u32,
    pub hyphenation_limit_lines: u32,
    #[serde(deserialize_with = "nullable_per_device_css")]
    pub per_device_css: String,
}
fn nullable_per_device_css<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let val = <Option<Value> as serde::Deserialize>::deserialize(d)?;
    match val {
        None | Some(Value::Null) => Ok("{}".into()),
        Some(Value::String(s)) => {
            if s.trim().is_empty() {
                Ok("{}".into())
            } else {
                Ok(s)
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
            format_map: None,
            kepubify: true,
            template_for_kepubify: String::new(),
            override_kobo_replace_existing: true,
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
            if let Some(map) = values.as_object_mut() {
                map.retain(|key, value| !key.starts_with("hyphenation_") || !value.is_null());
            }
            serde_json::from_value(values).map_err(io::Error::other)
        }
    }
    pub fn load() -> io::Result<Self> {
        Self::from_config(&folder::config_file(Self::FILE)?)
    }
    pub fn save(&self) -> io::Result<()> {
        let _: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&self.per_device_css).map_err(io::Error::other)?;
        folder::edit_config_json(Self::FILE, |dst| {
            let Value::Object(fields) = serde_json::to_value(self)? else {
                unreachable!()
            };
            dst.extend(fields);
            Ok(())
        })
    }
}

// Calibre selects CSS independently of the marketing name and screen size.
pub fn effective_product(product: u16, main: Option<&Path>) -> u16 {
    css_product(product, main).0
}

fn css_product(product: u16, main: Option<&Path>) -> (u16, Option<u16>) {
    let Some(main) = main.filter(|_| product == 0x4237) else {
        return (product, None);
    };
    let version = KoboVersion::read(main);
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
            all.push(String::from_utf8_lossy(&raw).into_owned());
        }
    }
    let css: std::collections::BTreeMap<String, String> =
        serde_json::from_str(if prefs.per_device_css.trim().is_empty() {
            "{}"
        } else {
            &prefs.per_device_css
        })
        .map_err(io::Error::other)?;
    let specific = css
        .get(&format!("pid={pid}"))
        .or_else(|| fallback.and_then(|old| css.get(&format!("pid={old}"))));
    for style in [css.get("pid=-1"), specific].into_iter().flatten() {
        if !style.is_empty() {
            all.push(style.clone());
        }
    }
    Ok(all.join("\n\n"))
}

fn is_html_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

fn inject_head_style(html: &str, css: &str) -> Option<String> {
    if css.trim().is_empty() {
        return None;
    }
    let style_block = format!("\n<style type=\"text/css\">\n{css}\n</style>\n");
    if let Some(pos) = find_ascii_case_insensitive(html, "</head>") {
        let mut updated = html.to_owned();
        updated.insert_str(pos, &style_block);
        return Some(updated);
    }
    if let Ok(doc) = bindery_formats::xml::Document::parse_with_options(
        html,
        bindery_formats::xml::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    ) && let Some(head) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("head"))
    {
        let range = head.range();
        let raw = &html[range.clone()];
        let mut updated = html.to_owned();
        if raw.ends_with("/>") {
            let tag_name = raw[1..]
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()?;
            updated.replace_range(
                range.end - 2..range.end,
                &format!(">{style_block}</{tag_name}>"),
            );
            return Some(updated);
        }
        if let Some(close_rel) = raw.rfind("</") {
            updated.insert_str(range.start + close_rel, &style_block);
            return Some(updated);
        }
    }
    None
}

fn style_book(
    source: &Path,
    dest: &Path,
    extra_css: &str,
    kepub: bool,
    justify: bool,
) -> io::Result<bool> {
    let mut archive = ZipArchive::new(File::open(source)?).map_err(io::Error::other)?;
    let mut has_css = false;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(io::Error::other)?;
        if !entry.is_dir()
            && entry
                .name()
                .map_err(io::Error::other)?
                .to_ascii_lowercase()
                .ends_with(".css")
        {
            has_css = true;
            break;
        }
    }
    let mut writer = ZipWriter::new(File::create(dest)?);
    let _ = writer.set_raw_comment(archive.comment().to_vec().into_boxed_slice());
    let overrides = css::Overrides::new(extra_css);
    let safe_css = (kepub || !has_css).then(|| bindery_formats::sanitize_extra_css(extra_css));
    let mut modified = false;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(io::Error::other)?;
        let name = entry.name().map_err(io::Error::other)?.into_owned();
        let sheet = name.to_ascii_lowercase().ends_with(".css");
        let html = safe_css.is_some() && is_html_entry(&name);
        if !entry.is_dir() && ((sheet && (!kepub || overrides.active())) || html) {
            let opts = entry.options();
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            let mut entry_changed = false;
            if sheet {
                if overrides.active()
                    && let Ok(text) = std::str::from_utf8(&data)
                {
                    let next = overrides.apply(text, kepub);
                    if next != text {
                        data = next.into_bytes();
                        entry_changed = true;
                    }
                }
                if !kepub && !extra_css.is_empty() {
                    data.extend_from_slice(b"\n\n");
                    data.extend_from_slice(extra_css.as_bytes());
                    data.push(b'\n');
                    entry_changed = true;
                }
            } else if let Some(css) = safe_css.as_deref()
                && let Ok(Some(reencoded)) =
                    bindery_formats::transform_xml_bytes(&data, &name, |text| {
                        let mut updated = if kepub && (overrides.active() || justify) {
                            overrides.inline(text, justify)
                        } else {
                            text.to_owned()
                        };
                        if let Some(with_style) = inject_head_style(&updated, css) {
                            updated = with_style;
                        }
                        updated
                    })
            {
                data = reencoded;
                entry_changed = true;
            }
            if entry_changed {
                modified = true;
                writer.start_file(&name, opts).map_err(io::Error::other)?;
                writer.write_all(&data)?;
            } else {
                // Re-open to raw-copy untouched entries without re-deflating.
                drop(entry);
                let raw_entry = archive.by_index(i).map_err(io::Error::other)?;
                writer.raw_copy_file(raw_entry).map_err(io::Error::other)?;
                if html && justify {
                    modified = true;
                }
            }
        } else {
            writer.raw_copy_file(entry).map_err(io::Error::other)?;
        }
    }
    writer.finish().map_err(io::Error::other)?;
    Ok(modified)
}
pub(super) struct Copy {
    pub dir: tempfile::TempDir,
    pub kepub: bool,
    output_kepub: bool,
}
impl Copy {
    pub(crate) fn file(&self) -> PathBuf {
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
    let Ok(result) = crate::kobo_metadata::render_template(template, &data, Some(&book.stored))
    else {
        return true;
    };
    !matches!(
        result.trim().to_lowercase().as_str(),
        "" | "false" | "0" | "no"
    )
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
    let mut css = css_for(main, product, &prefs)?;
    if convert {
        let hyphens = prefs.hyphenation();
        if !hyphens.is_empty() {
            css = format!("{hyphens}\n\n{css}");
        }
    }
    if !convert && css.trim().is_empty() {
        return Ok(None);
    }
    if bindery_formats::epub_has_encrypted_content(source).map_err(io::Error::other)? {
        return Ok(None);
    }
    if !convert
        && bindery_formats::ebook_rs::EpubArchive::open(source)
            .is_ok_and(|a| a.contains("META-INF/signatures.xml"))
    {
        return Ok(None);
    }
    let new = Copy {
        dir: tempfile::tempdir()?,
        kepub: convert,
        output_kepub: convert || book.format == "kepub",
    };
    if convert {
        let justify = bindery_catalogue::conversion_preferences::kepub_prefer_justification()
            .unwrap_or(false);
        if !justify && css.trim().is_empty() {
            bindery_formats::convert(source, &new.file()).map_err(io::Error::other)?;
        } else {
            let raw = new.dir.path().join("converted.kepub");
            bindery_formats::convert(source, &raw).map_err(io::Error::other)?;
            if !style_book(&raw, &new.file(), &css, true, justify)? {
                return Err(io::Error::other(
                    "The converted book has no chapters for Kobo styles.",
                ));
            }
        }
    } else if !style_book(source, &new.file(), &css, false, false)? {
        return Ok(None);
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
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let ver: i64 = tx
        .query_row("SELECT version FROM dbversion LIMIT 1", [], |r| r.get(0))
        .map_err(io::Error::other)?;
    let legacy = profile.config == "KOBO";
    let fw = crate::kobo_catalogue::firmware(&main);
    if crate::kobo_catalogue::check_database(ver, &fw, config, legacy).is_err() {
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
    tx.execute(
        "DELETE FROM content WHERE ContentID=? AND Accessibility=1 AND IsDownloaded IN ('false',0)",
        [&id],
    )
    .map_err(io::Error::other)?;
    if config["override_kobo_replace_existing"]
        .as_bool()
        .unwrap_or(true)
    {
        tx.execute(
            "UPDATE content SET ___FileSize=?1 WHERE ContentID=?2 AND ContentType=6 AND CAST(___FileSize AS INTEGER) IS NOT ?1",
            rusqlite::params![size, id],
        )
        .map_err(io::Error::other)?;
    }
    tx.commit().map_err(io::Error::other)?;
    if config["upload_covers"] != true {
        let version = KoboVersion::read(&main);
        let (full, tolino) = screen(profile.usb_product, &version.model);
        let fw = version.firmware.as_slice();
        let tree = !tolino && fw >= &[2, 9, 0][..];
        let card = slot != Storage::Main && ver >= 77 && fw >= &[2, 4, 1][..];
        let name = image_id(&id, tolino, ver);
        let mut names = vec![name];
        if tolino && ver >= 191 {
            names.push(image_id(&id, true, 191));
            names.push(image_id(&id, false, ver));
        }
        for name in names {
            let (base, dir) = kobo_covers::cover_cache_dir(
                main.as_path(),
                card.then_some(root),
                false,
                tolino,
                tree,
                &name,
            );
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn style_book_handles_utf16_chapters_and_self_closing_head() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("utf16.kepub.epub");
        let dst = dir.path().join("styled.kepub.epub");
        let xhtml = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head/><body><p><span class=\"koboSpan\" id=\"kobo.1.1\"> Hello. </span></p></body></html>";
        let mut utf16 = vec![0xffu8, 0xfe];
        for u in xhtml.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        {
            let mut z = ZipWriter::new(File::create(&src).unwrap());
            z.start_file("ch1.xhtml", zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(&utf16).unwrap();
            z.finish().unwrap();
        }
        assert!(style_book(&src, &dst, "body { margin: 0; }", true, true).unwrap());
        let mut z = ZipArchive::new(File::open(&dst).unwrap()).unwrap();
        let mut out_bytes = Vec::new();
        z.by_name("ch1.xhtml")
            .unwrap()
            .read_to_end(&mut out_bytes)
            .unwrap();
        assert_eq!(&out_bytes[..2], &[0xff, 0xfe]);
        let decoded = bindery_formats::decode_xml_text(&out_bytes, "ch1.xhtml").unwrap();
        assert!(decoded.contains("body { margin: 0; }"));
        assert!(decoded.contains(" <span class=\"koboSpan\" id=\"kobo.1.1\">Hello.</span> "));
    }
}
