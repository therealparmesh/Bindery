//! Read and write calibre's saved conversion defaults (`look_and_feel`,
//! `search_and_replace`, and `pdf_output`) used by `ebook-rs`'s conversion pipeline.

use crate::{Result, preferences::config_dir};
use bindery_formats::ConvertOptions;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LookAndFeel {
    #[serde(deserialize_with = "null_as_false")]
    pub remove_paragraph_spacing: bool,
    pub extra_css: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub smarten_punctuation: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct SearchAndReplace {
    /// Calibre 9.20 GUI JSON-encoded array of `[pattern, replacement]` pairs.
    pub search_replace: Option<String>,
    pub sr1_search: Option<String>,
    pub sr1_replace: Option<String>,
    pub sr2_search: Option<String>,
    pub sr2_replace: Option<String>,
    pub sr3_search: Option<String>,
    pub sr3_replace: Option<String>,
}

fn parse_search_replace_rules(sr: &SearchAndReplace) -> Result<Vec<(String, String)>> {
    // Match calibre.ebooks.conversion.preprocess.HTMLPreProcessor:
    // sr1..sr3 are inserted at index 0, then reversed(search_replace) at index 0,
    // so execution order is: search_replace items in order, then sr3, sr2, sr1.
    let mut rules = Vec::new();
    if let Some(raw) = sr.search_replace.as_deref().map(str::trim)
        && !raw.is_empty()
        && raw != "[]"
    {
        let pairs: Vec<(String, Option<String>)> = serde_json::from_str(raw)
            .map_err(|e| format!("Invalid search_replace JSON list: {e}"))?;
        for (pat, rep) in pairs {
            if !pat.is_empty() {
                rules.push((pat, rep.unwrap_or_default()));
            }
        }
    }
    for (pat, rep) in [
        (&sr.sr3_search, &sr.sr3_replace),
        (&sr.sr2_search, &sr.sr2_replace),
        (&sr.sr1_search, &sr.sr1_replace),
    ] {
        if let Some(p) = pat.as_deref().filter(|s| !s.is_empty()) {
            rules.push((p.to_owned(), rep.clone().unwrap_or_default()));
        }
    }
    Ok(rules)
}

fn paper_size_points(name: &str) -> Option<(f32, f32)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "a0" => Some((2383.94, 3370.39)),
        "a1" => Some((1683.78, 2383.94)),
        "a2" => Some((1190.55, 1683.78)),
        "a3" => Some((841.89, 1190.55)),
        "a4" => Some((595.28, 841.89)),
        "a5" => Some((419.53, 595.28)),
        "a6" => Some((297.64, 419.53)),
        "b0" => Some((2834.65, 4008.19)),
        "b1" => Some((2004.09, 2834.65)),
        "b2" => Some((1417.32, 2004.09)),
        "b3" => Some((1000.63, 1417.32)),
        "b4" => Some((708.66, 1000.63)),
        "b5" => Some((498.90, 708.66)),
        "b6" => Some((354.33, 498.90)),
        "letter" => Some((612.0, 792.0)),
        "legal" => Some((612.0, 1008.0)),
        "executive" => Some((522.0, 756.0)),
        "tabloid" | "ledger" => Some((792.0, 1224.0)),
        "folio" => Some((595.28, 935.43)),
        _ => None,
    }
}

fn unit_to_points(unit: Option<&str>) -> f32 {
    match unit.unwrap_or("inch").trim().to_ascii_lowercase().as_str() {
        "point" => 1.0,
        "inch" => 72.0,
        "millimeter" => 72.0 / 25.4,
        "centimeter" => 72.0 / 2.54,
        "pica" => 12.0,
        "didot" => 72.0 / 67.567,
        "cicero" => 12.0 * 72.0 / 67.567,
        "devicepixel" => 0.75,
        _ => 72.0,
    }
}

fn parse_custom_size(raw: &str, unit: Option<&str>) -> Option<(f32, f32)> {
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let w: f32 = w.trim().parse().ok()?;
    let h: f32 = h.trim().parse().ok()?;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = unit_to_points(unit);
    Some((w * scale, h * scale))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PdfPageSize {
    #[default]
    Letter,
    A4,
    Trade6x9,
    Custom,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PdfOutput {
    pub pdf_page_width: Option<f32>,
    pub pdf_page_height: Option<f32>,
    pub pdf_margin: Option<f32>,
    pub pdf_font_size: Option<f32>,
}

impl<'de> Deserialize<'de> for PdfOutput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let map = Map::<String, Value>::deserialize(deserializer)?;
        Ok(Self::from_map(&map))
    }
}

impl PdfOutput {
    fn from_map(map: &Map<String, Value>) -> Self {
        let f32_key = |k: &str| {
            map.get(k)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| v as f32)
        };
        let unit = map.get("unit").and_then(Value::as_str);
        let (width, height) = if let Some(custom) = map.get("custom_size").and_then(Value::as_str)
            && let Some((w, h)) = parse_custom_size(custom, unit)
        {
            (Some(w), Some(h))
        } else if let Some(paper) = map.get("paper_size").and_then(Value::as_str)
            && let Some((w, h)) = paper_size_points(paper)
        {
            (Some(w), Some(h))
        } else {
            (f32_key("pdf_page_width"), f32_key("pdf_page_height"))
        };
        let margins: Vec<f32> = [
            "pdf_page_margin_left",
            "pdf_page_margin_right",
            "pdf_page_margin_top",
            "pdf_page_margin_bottom",
        ]
        .into_iter()
        .filter_map(f32_key)
        .collect();
        let pdf_margin = if !margins.is_empty() {
            Some(margins.iter().sum::<f32>() / margins.len() as f32)
        } else {
            f32_key("pdf_margin")
        };
        let pdf_font_size = f32_key("pdf_default_font_size").or_else(|| f32_key("pdf_font_size"));
        Self {
            pdf_page_width: width,
            pdf_page_height: height,
            pdf_margin,
            pdf_font_size,
        }
    }

    pub fn page_size(&self) -> PdfPageSize {
        match (self.pdf_page_width, self.pdf_page_height) {
            (None, None) => PdfPageSize::Letter,
            (Some(w), Some(h)) if (w - 612.0).abs() < 1.0 && (h - 792.0).abs() < 1.0 => {
                PdfPageSize::Letter
            }
            (Some(w), Some(h)) if (w - 595.28).abs() < 1.0 && (h - 841.89).abs() < 1.0 => {
                PdfPageSize::A4
            }
            (Some(w), Some(h)) if (w - 432.0).abs() < 1.0 && (h - 648.0).abs() < 1.0 => {
                PdfPageSize::Trade6x9
            }
            _ => PdfPageSize::Custom,
        }
    }

    fn validate(&self) -> Result<()> {
        let width = self.pdf_page_width.unwrap_or(612.0);
        let height = self.pdf_page_height.unwrap_or(792.0);
        let margin = self.pdf_margin.unwrap_or(54.0);
        let font = self.pdf_font_size.unwrap_or(11.0);
        if !width.is_finite() || width < 72.0 {
            return Err("PDF page width must be at least 72 pt.".into());
        }
        if !height.is_finite() || height < 72.0 {
            return Err("PDF page height must be at least 72 pt.".into());
        }
        if !margin.is_finite() || margin < 0.0 || margin * 2.0 >= width.min(height) {
            return Err("PDF margin must be non-negative and smaller than half the page.".into());
        }
        if !font.is_finite() || !(1.0..=100.0).contains(&font) {
            return Err("PDF font size must be between 1 and 100 pt.".into());
        }
        Ok(())
    }
}

/// Active conversion preferences stored in Calibre's `conversion/*.py` files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Defaults {
    pub look_and_feel: LookAndFeel,
    pub search_replace: SearchAndReplace,
    pub pdf_output: PdfOutput,
}

impl Defaults {
    pub fn load() -> Result<Self> {
        Ok(Self {
            look_and_feel: load_output("look_and_feel")?,
            search_replace: load_output("search_and_replace")?,
            pdf_output: load_output("pdf_output")?,
        })
    }

    pub fn pdf_page_size(&self) -> PdfPageSize {
        self.pdf_output.page_size()
    }

    /// Load Bindery's editable conversion preferences (`smarten_punctuation` and
    /// `pdf_page_size`) independently of `search_and_replace.py` so an invalid
    /// search/replace file never resets valid look-and-feel or PDF settings.
    pub fn load_preferences() -> (bool, PdfPageSize) {
        let smarten = load_output::<LookAndFeel>("look_and_feel")
            .unwrap_or_default()
            .smarten_punctuation;
        let pdf_size = load_output::<PdfOutput>("pdf_output")
            .unwrap_or_default()
            .page_size();
        (smarten, pdf_size)
    }

    /// Persist Bindery's everyday conversion preferences (`smarten_punctuation` and
    /// `pdf_page_size`) to Calibre's `conversion/*.py` files while leaving all other
    /// migrated Calibre conversion keys untouched.
    pub fn save_preferences(smarten_punctuation: bool, pdf_page_size: PdfPageSize) -> Result<()> {
        let current_lf = load_output::<LookAndFeel>("look_and_feel")?;
        if current_lf.smarten_punctuation != smarten_punctuation {
            edit_output("look_and_feel", |existing| {
                existing.insert(
                    "smarten_punctuation".into(),
                    Value::Bool(smarten_punctuation),
                );
                Ok(())
            })?;
        }
        if pdf_page_size != PdfPageSize::Custom {
            let current_pdf = load_output::<PdfOutput>("pdf_output")?;
            if current_pdf.page_size() != pdf_page_size {
                edit_output("pdf_output", |existing| {
                    for legacy in ["pdf_page_width", "pdf_page_height"] {
                        existing.remove(legacy);
                    }
                    match pdf_page_size {
                        PdfPageSize::Letter => {
                            existing.insert("paper_size".into(), Value::String("letter".into()));
                            existing.remove("custom_size");
                            existing.remove("unit");
                        }
                        PdfPageSize::A4 => {
                            existing.insert("paper_size".into(), Value::String("a4".into()));
                            existing.remove("custom_size");
                            existing.remove("unit");
                        }
                        PdfPageSize::Trade6x9 => {
                            existing.insert("custom_size".into(), Value::String("6x9".into()));
                            existing.insert("unit".into(), Value::String("inch".into()));
                            existing.remove("paper_size");
                        }
                        PdfPageSize::Custom => {}
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn validated_search_replace(&self) -> Result<Vec<(String, String)>> {
        self.pdf_output.validate()?;
        let rules = parse_search_replace_rules(&self.search_replace)?;
        for (pat, _) in &rules {
            if !pat.is_empty() {
                regex::Regex::new(pat)
                    .map_err(|e| format!("Invalid search/replace regex {pat:?}: {e}"))?;
            }
        }
        Ok(rules)
    }

    pub(crate) fn convert_options(&self) -> Result<ConvertOptions> {
        let search_replace = self.validated_search_replace()?;
        let lf = &self.look_and_feel;
        let pdf = &self.pdf_output;
        let extra_css = lf
            .extra_css
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(ConvertOptions {
            extra_css,
            smarten_punctuation: lf.smarten_punctuation,
            remove_paragraph_spacing: lf.remove_paragraph_spacing,
            search_replace,
            pdf_page_width: pdf.pdf_page_width,
            pdf_page_height: pdf.pdf_page_height,
            pdf_margin: pdf.pdf_margin,
            pdf_font_size: pdf.pdf_font_size,
            ..Default::default()
        })
    }
}

fn load_output<T>(name: &str) -> Result<T>
where
    T: serde::de::DeserializeOwned + Default,
{
    let Some(dir) = config_dir() else {
        return Ok(T::default());
    };
    let data = contents(&dir.join("conversion").join(format!("{name}.py")))?;
    let fields = decode_recommendations(&data)?;
    Ok(serde_json::from_value(Value::Object(fields))?)
}

fn edit_output(
    name: &str,
    mutate: impl FnOnce(&mut Map<String, Value>) -> Result<()>,
) -> Result<()> {
    let dir = config_dir()
        .ok_or("No Bindery settings directory")?
        .join("conversion");
    fs::create_dir_all(&dir)?;
    let _lock = crate::preferences::config_lock(
        &dir,
        &format!(".bindery-{}.lock", name.trim_end_matches("_output")),
    )?;
    let dest = dir.join(format!("{name}.py"));
    let mut existing = decode_recommendations(&contents(&dest)?)?;
    mutate(&mut existing)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(b"json:")?;
    serde_json::to_writer_pretty(file.as_file_mut(), &existing)?;
    file.as_file_mut().sync_all()?;
    file.persist(dest)?;
    Ok(())
}

fn contents(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(data) => Ok(data),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

/// Decode calibre's current JSON and historical literal conversion settings.
pub fn decode_recommendations(data: &[u8]) -> Result<Map<String, Value>> {
    if data.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    if let Some(json) = data.strip_prefix(b"json:") {
        return Ok(serde_json::from_slice(json)?);
    }
    let raw = std::str::from_utf8(data)?;
    let literal = match raw.trim().parse::<py_literal::Value>() {
        Ok(v) => v,
        // Historical GuiRecommendations wrote one repr-escaped key/value per line.
        Err(_) if !raw.contains("'''") && !raw.contains("\"\"\"") => {
            raw.lines().collect::<Vec<_>>().join(" ").trim().parse()?
        }
        Err(e) => return Err(e.into()),
    };
    match json_value(literal)? {
        Value::Object(map) => Ok(map),
        _ => Err("Expected a dictionary of conversion settings".into()),
    }
}

pub(crate) fn json_value(literal: py_literal::Value) -> Result<Value> {
    use py_literal::Value as Py;
    Ok(match literal {
        Py::String(v) => Value::String(v),
        Py::Boolean(v) => Value::Bool(v),
        Py::None => Value::Null,
        Py::Integer(v) => {
            let n: serde_json::Number = v.to_string().parse()?;
            if n.is_f64() {
                return Err(
                    "Integer in saved conversion settings exceeds JSON integer precision".into(),
                );
            }
            Value::Number(n)
        }
        Py::Float(v) => Value::Number(
            serde_json::Number::from_f64(v).ok_or("Invalid number in conversion settings")?,
        ),
        Py::List(v) | Py::Tuple(v) | Py::Set(v) => {
            Value::Array(v.into_iter().map(json_value).collect::<Result<_>>()?)
        }
        Py::Dict(v) => {
            let mut map = Map::new();
            for (key, value) in v {
                let Py::String(key) = key else {
                    return Err("Expected a conversion setting name".into());
                };
                map.insert(key, json_value(value)?);
            }
            Value::Object(map)
        }
        _ => {
            return Err(
                "Cannot preserve an unsupported value in the saved conversion settings".into(),
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_calibre_nulls_and_search_replace_json_array_work() {
        let lf: LookAndFeel = serde_json::from_str(
            r#"{"remove_paragraph_spacing":null,"smarten_punctuation":null,"extra_css":null,"base_font_size":12.0}"#,
        )
        .unwrap();
        assert_eq!(lf, LookAndFeel::default());

        let mut d = Defaults::default();
        d.search_replace.search_replace = Some(r#"[["foo", null], ["baz","qux"]]"#.into());
        d.search_replace.sr1_search = Some("one".into());
        d.search_replace.sr1_replace = Some("1".into());
        d.search_replace.sr3_search = Some("three".into());
        d.search_replace.sr3_replace = Some("3".into());
        let opts = d.convert_options().unwrap();
        assert_eq!(
            opts.search_replace,
            vec![
                ("foo".into(), String::new()),
                ("baz".into(), "qux".into()),
                ("three".into(), "3".into()),
                ("one".into(), "1".into()),
            ]
        );
    }

    #[test]
    fn rejects_invalid_search_replace_and_pdf_limits() {
        let mut d = Defaults::default();
        d.search_replace.search_replace = Some("not-json".into());
        assert!(d.convert_options().is_err());

        d.search_replace.search_replace = None;
        d.search_replace.sr1_search = Some("[unclosed".into());
        assert!(d.convert_options().is_err());

        let mut bad_pdf = Defaults::default();
        bad_pdf.pdf_output.pdf_page_width = Some(50.0);
        assert!(bad_pdf.convert_options().is_err());
        bad_pdf.pdf_output.pdf_page_width = Some(400.0);
        bad_pdf.pdf_output.pdf_margin = Some(250.0);
        assert!(bad_pdf.convert_options().is_err());
        bad_pdf.pdf_output.pdf_margin = Some(36.0);
        bad_pdf.pdf_output.pdf_font_size = Some(101.0);
        assert!(bad_pdf.convert_options().is_err());
    }

    #[test]
    fn save_preferences_writes_calibre_keys_and_preserves_other_settings() {
        let child = "BINDERY_CONV_PREFS_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion_preferences::tests::save_preferences_writes_calibre_keys_and_preserves_other_settings",
                    "--nocapture",
                ])
                .env(child, "1")
                .env("BINDERY_CONFIG_DIRECTORY", cfg.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let conv = crate::preferences::config_dir().unwrap().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("look_and_feel.py"),
            b"json:{\"base_font_size\": 11.5, \"extra_css\": \"p { margin: 0; }\", \"unknown_key\": 42}",
        )
        .unwrap();
        fs::write(
            conv.join("pdf_output.py"),
            b"json:{\"pdf_serif_family\": \"Georgia\", \"pdf_page_margin_left\": 36.0, \"pdf_default_font_size\": 20.0}",
        )
        .unwrap();
        fs::write(
            conv.join("search_and_replace.py"),
            b"json:{\"search_replace\": \"not-valid-json\"}",
        )
        .unwrap();

        Defaults::save_preferences(true, PdfPageSize::A4).unwrap();
        let lf_map =
            decode_recommendations(&fs::read(conv.join("look_and_feel.py")).unwrap()).unwrap();
        assert_eq!(lf_map["smarten_punctuation"], true);
        assert_eq!(lf_map["base_font_size"], 11.5);
        assert_eq!(lf_map["extra_css"], "p { margin: 0; }");
        assert_eq!(lf_map["unknown_key"], 42);

        let pdf_map =
            decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert_eq!(pdf_map["paper_size"], "a4");
        assert!(!pdf_map.contains_key("custom_size"));
        assert_eq!(pdf_map["pdf_serif_family"], "Georgia");
        assert_eq!(pdf_map["pdf_page_margin_left"], 36.0);
        assert_eq!(pdf_map["pdf_default_font_size"], 20.0);

        let sr_map =
            decode_recommendations(&fs::read(conv.join("search_and_replace.py")).unwrap()).unwrap();
        assert_eq!(sr_map["search_replace"], "not-valid-json");

        // Corrupt search_and_replace.py must NOT reset load_preferences() or skip resetting back to defaults.
        fs::write(conv.join("search_and_replace.py"), b"{corrupt").unwrap();
        assert_eq!(Defaults::load_preferences(), (true, PdfPageSize::A4));
        Defaults::save_preferences(false, PdfPageSize::Letter).unwrap();
        assert_eq!(Defaults::load_preferences(), (false, PdfPageSize::Letter));
        let pdf_letter =
            decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert_eq!(pdf_letter["paper_size"], "letter");
        assert!(!pdf_letter.contains_key("custom_size"));

        // Restore valid search_and_replace.py so Defaults::load() can verify Trade6x9 round-trip.
        fs::write(
            conv.join("search_and_replace.py"),
            b"json:{\"search_replace\": \"not-valid-json\"}",
        )
        .unwrap();
        Defaults::save_preferences(true, PdfPageSize::Trade6x9).unwrap();
        let pdf_6x9 =
            decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert_eq!(pdf_6x9["custom_size"], "6x9");
        assert_eq!(pdf_6x9["unit"], "inch");
        assert!(!pdf_6x9.contains_key("paper_size"));
        assert_eq!(
            Defaults::load().unwrap().pdf_page_size(),
            PdfPageSize::Trade6x9
        );

        // Corrupt look_and_feel.py must propagate an error instead of silently returning Ok.
        fs::write(conv.join("look_and_feel.py"), b"json:{corrupt").unwrap();
        assert!(Defaults::save_preferences(false, PdfPageSize::Letter).is_err());
    }

    #[test]
    fn pdf_output_reads_calibre_paper_size_custom_size_and_legacy_keys() {
        let from_a4: PdfOutput = serde_json::from_str(
            r#"{
                "paper_size": "a4",
                "pdf_page_margin_left": 36.0,
                "pdf_page_margin_right": 36.0,
                "pdf_page_margin_top": 36.0,
                "pdf_page_margin_bottom": 36.0,
                "pdf_default_font_size": 12.0
            }"#,
        )
        .unwrap();
        assert_eq!(from_a4.page_size(), PdfPageSize::A4);
        assert_eq!(from_a4.pdf_margin, Some(36.0));
        assert_eq!(from_a4.pdf_font_size, Some(12.0));

        let from_custom: PdfOutput = serde_json::from_str(
            r#"{"custom_size": "6x9", "unit": "inch", "pdf_default_font_size": 11.0}"#,
        )
        .unwrap();
        assert_eq!(from_custom.page_size(), PdfPageSize::Trade6x9);

        let from_other: PdfOutput = serde_json::from_str(
            r#"{"pdf_page_width": 500.0, "pdf_page_height": 700.0, "pdf_margin": 40.0, "pdf_font_size": 10.5}"#,
        )
        .unwrap();
        assert_eq!(from_other.page_size(), PdfPageSize::Custom);
        assert_eq!(from_other.pdf_margin, Some(40.0));
        assert_eq!(from_other.pdf_font_size, Some(10.5));
    }
}
