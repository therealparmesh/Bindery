//! Read and write calibre's saved conversion defaults (`look_and_feel`,
//! `search_and_replace`, and `pdf_output`) used by `ebook-rs`'s conversion pipeline.

use crate::{Result, preferences::config_dir};
use bindery_formats::ConvertOptions;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}

fn none_as_empty_str<S: Serializer>(
    value: &Option<String>,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(value.as_deref().unwrap_or(""))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookAndFeel {
    #[serde(deserialize_with = "null_as_false")]
    pub remove_paragraph_spacing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_css: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub smarten_punctuation: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub optimize_epub: bool,
}

impl LookAndFeel {
    pub(crate) fn save(&self) -> Result<()> {
        let remove: &[&str] = if self.extra_css.is_none() {
            &["extra_css"]
        } else {
            &[]
        };
        save_output_removing("look_and_feel", self, remove)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchAndReplace {
    /// Calibre 9.20 GUI JSON-encoded array of `[pattern, replacement]` pairs.
    pub search_replace: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr1_search: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr1_replace: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr2_search: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr2_replace: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr3_search: Option<String>,
    #[serde(serialize_with = "none_as_empty_str")]
    pub sr3_replace: Option<String>,
}

impl SearchAndReplace {
    fn save(&self) -> Result<()> {
        save_output("search_and_replace", self)
    }

    pub fn rules(&self) -> Result<Vec<(String, String)>> {
        parse_search_replace_rules(self)
    }

    pub fn set_rules(&mut self, rules: Vec<(String, String)>) -> Result<()> {
        let filtered: Vec<(String, String)> = rules
            .into_iter()
            .filter(|(pat, _)| !pat.is_empty())
            .collect();
        self.search_replace = if filtered.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&filtered)?)
        };
        self.sr1_search = None;
        self.sr1_replace = None;
        self.sr2_search = None;
        self.sr2_replace = None;
        self.sr3_search = None;
        self.sr3_replace = None;
        Ok(())
    }

    fn semantically_eq(&self, other: &Self) -> bool {
        fn norm(v: &Option<String>) -> &str {
            v.as_deref().unwrap_or("")
        }
        norm(&self.search_replace) == norm(&other.search_replace)
            && norm(&self.sr1_search) == norm(&other.sr1_search)
            && norm(&self.sr1_replace) == norm(&other.sr1_replace)
            && norm(&self.sr2_search) == norm(&other.sr2_search)
            && norm(&self.sr2_replace) == norm(&other.sr2_replace)
            && norm(&self.sr3_search) == norm(&other.sr3_search)
            && norm(&self.sr3_replace) == norm(&other.sr3_replace)
    }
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

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PdfOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_margin: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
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

    #[cfg(test)]
    fn load() -> Result<Self> {
        load_output("pdf_output")
    }

    fn save(&self) -> Result<()> {
        edit_output("pdf_output", |existing| {
            let f32_key = |map: &Map<String, Value>, k: &str| {
                map.get(k)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .map(|v| v as f32)
            };

            for legacy in [
                "pdf_page_width",
                "pdf_page_height",
                "pdf_margin",
                "pdf_font_size",
            ] {
                existing.remove(legacy);
            }

            let existing_unit = existing.get("unit").and_then(Value::as_str);
            let existing_custom = existing
                .get("custom_size")
                .and_then(Value::as_str)
                .and_then(|c| parse_custom_size(c, existing_unit));
            let keep_custom = existing_custom.is_some_and(|(ow, oh)| {
                self.pdf_page_width.is_some_and(|w| (w - ow).abs() < 0.01)
                    && self.pdf_page_height.is_some_and(|h| (h - oh).abs() < 0.01)
            });
            let keep_paper = !keep_custom
                && existing_custom.is_none()
                && existing
                    .get("paper_size")
                    .and_then(Value::as_str)
                    .and_then(paper_size_points)
                    .is_some_and(|(ow, oh)| {
                        self.pdf_page_width.is_some_and(|w| (w - ow).abs() < 0.01)
                            && self.pdf_page_height.is_some_and(|h| (h - oh).abs() < 0.01)
                    });

            if keep_paper || keep_custom {
                // Dimensions unchanged: preserve stock Calibre's paper_size (or custom_size+unit).
            } else if self.pdf_page_width.is_some() || self.pdf_page_height.is_some() {
                let w = self.pdf_page_width.unwrap_or(612.0);
                let h = self.pdf_page_height.unwrap_or(792.0);
                existing.insert("custom_size".into(), Value::String(format!("{w}x{h}")));
                existing.insert("unit".into(), Value::String("point".into()));
                existing.remove("paper_size");
            } else {
                existing.remove("custom_size");
                existing.remove("paper_size");
            }

            let margin_keys = [
                "pdf_page_margin_left",
                "pdf_page_margin_right",
                "pdf_page_margin_top",
                "pdf_page_margin_bottom",
            ];
            let existing_margins: Vec<f32> = margin_keys
                .into_iter()
                .filter_map(|k| f32_key(existing, k))
                .collect();
            let keep_margins = !existing_margins.is_empty()
                && self.pdf_margin.is_some_and(|m| {
                    let avg = existing_margins.iter().sum::<f32>() / existing_margins.len() as f32;
                    (m - avg).abs() < 0.01
                });

            if keep_margins {
                // Margin unchanged: preserve stock Calibre's 4 individual per-side margins.
            } else if let Some(m) = self.pdf_margin {
                let val = serde_json::json!(m);
                for k in margin_keys {
                    existing.insert(k.into(), val.clone());
                }
            } else {
                for k in margin_keys {
                    existing.remove(k);
                }
            }

            if let Some(f) = self.pdf_font_size {
                existing.insert("pdf_default_font_size".into(), serde_json::json!(f));
            } else {
                existing.remove("pdf_default_font_size");
            }
            Ok(())
        })
    }

    pub fn validate(&self) -> Result<()> {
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

    pub fn save(&self) -> Result<()> {
        self.pdf_output.validate()?;
        let sr_changed = !load_output::<SearchAndReplace>("search_and_replace")
            .unwrap_or_default()
            .semantically_eq(&self.search_replace);
        if sr_changed {
            self.validated_search_replace()?;
        }
        if load_output::<LookAndFeel>("look_and_feel").unwrap_or_default() != self.look_and_feel {
            self.look_and_feel.save()?;
        }
        if sr_changed {
            self.search_replace.save()?;
        }
        if load_output::<PdfOutput>("pdf_output").unwrap_or_default() != self.pdf_output {
            self.pdf_output.save()?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.validated_search_replace().map(|_| ())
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
            optimize_epub: lf.optimize_epub,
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

fn save_output<T: Serialize>(name: &str, prefs: &T) -> Result<()> {
    save_output_removing(name, prefs, &[])
}

fn save_output_removing<T: Serialize>(name: &str, prefs: &T, remove_keys: &[&str]) -> Result<()> {
    let patch = serde_json::to_value(prefs)?;
    edit_output(name, |existing| {
        for key in remove_keys {
            existing.remove(*key);
        }
        if let Value::Object(v) = patch {
            existing.extend(v);
        }
        Ok(())
    })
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
        d.search_replace.search_replace = Some(r#"[["foo","bar"],["baz","qux"]]"#.into());
        d.search_replace.sr1_search = Some("one".into());
        d.search_replace.sr1_replace = Some("1".into());
        d.search_replace.sr3_search = Some("three".into());
        d.search_replace.sr3_replace = Some("3".into());
        let opts = d.convert_options().unwrap();
        assert_eq!(
            opts.search_replace,
            vec![
                ("foo".into(), "bar".into()),
                ("baz".into(), "qux".into()),
                ("three".into(), "3".into()),
                ("one".into(), "1".into()),
            ]
        );
    }

    #[test]
    fn rejects_invalid_search_replace_json_and_regex() {
        let mut d = Defaults::default();
        d.search_replace.search_replace = Some("not-json".into());
        assert!(d.validate().is_err());

        d.search_replace.search_replace = None;
        d.search_replace.sr1_search = Some("[unclosed".into());
        assert!(d.validate().is_err());

        let mut bad_pdf = Defaults::default();
        bad_pdf.pdf_output.pdf_page_width = Some(50.0);
        assert!(bad_pdf.validate().is_err());
        bad_pdf.pdf_output.pdf_page_width = Some(400.0);
        bad_pdf.pdf_output.pdf_margin = Some(250.0);
        assert!(bad_pdf.validate().is_err());
        bad_pdf.pdf_output.pdf_margin = Some(36.0);
        bad_pdf.pdf_output.pdf_font_size = Some(101.0);
        assert!(bad_pdf.validate().is_err());
    }

    #[test]
    fn saves_only_modified_sections_and_preserves_unknown_calibre_keys() {
        let child = "BINDERY_CONV_PREFS_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion_preferences::tests::saves_only_modified_sections_and_preserves_unknown_calibre_keys",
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
            b"json:{\"base_font_size\": 11.5, \"unknown_key\": 42}",
        )
        .unwrap();

        // Modifying only look_and_feel preserves unknown keys and does not create search_and_replace.py.
        let mut d = Defaults::load().unwrap();
        d.look_and_feel.smarten_punctuation = true;
        d.look_and_feel.extra_css = Some("p { margin: 0; }".into());
        d.save().unwrap();
        assert!(conv.join("look_and_feel.py").is_file());
        assert!(!conv.join("search_and_replace.py").exists());
        let lf_map =
            decode_recommendations(&fs::read(conv.join("look_and_feel.py")).unwrap()).unwrap();
        assert_eq!(lf_map["base_font_size"], 11.5);
        assert_eq!(lf_map["unknown_key"], 42);
        assert_eq!(lf_map["extra_css"], "p { margin: 0; }");

        // Clearing extra_css removes the stale key while still preserving unknown keys.
        d.look_and_feel.extra_css = None;
        d.save().unwrap();
        let lf_map =
            decode_recommendations(&fs::read(conv.join("look_and_feel.py")).unwrap()).unwrap();
        assert!(!lf_map.contains_key("extra_css"));
        assert_eq!(lf_map["unknown_key"], 42);

        // Saving unrelated LookAndFeel changes preserves an unparseable search_and_replace.py.
        fs::write(
            conv.join("search_and_replace.py"),
            b"json:{\"search_replace\": \"not-valid-json\"}",
        )
        .unwrap();
        let mut with_bad_sr = Defaults::load().unwrap();
        with_bad_sr.look_and_feel.optimize_epub = true;
        with_bad_sr.save().unwrap();
        let sr_after =
            decode_recommendations(&fs::read(conv.join("search_and_replace.py")).unwrap()).unwrap();
        assert_eq!(sr_after["search_replace"], "not-valid-json");
        assert!(Defaults::load().unwrap().look_and_feel.optimize_epub);

        // SearchAndReplace serializes None sr1_search/sr1_replace as empty strings.
        let sr = SearchAndReplace {
            sr1_search: Some("old".into()),
            ..Default::default()
        };
        sr.save().unwrap();
        let raw_sr = fs::read(conv.join("search_and_replace.py")).unwrap();
        assert!(raw_sr.starts_with(b"json:"));
        let sr_map = decode_recommendations(&raw_sr).unwrap();
        assert_eq!(sr_map["sr1_search"], "old");
        assert_eq!(sr_map["sr1_replace"], "");
        assert_eq!(sr_map["sr2_search"], "");
    }

    #[test]
    fn search_replace_null_replacement_and_pdf_output_calibre_keys_roundtrip() {
        let mut d = Defaults::default();
        d.search_replace.search_replace = Some(r#"[["foo", null], ["bar", "baz"]]"#.into());
        let opts = d.convert_options().unwrap();
        assert_eq!(
            opts.search_replace,
            vec![("foo".into(), String::new()), ("bar".into(), "baz".into())]
        );

        // Read stock Calibre paper_size, margins, and default font size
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
        assert!((from_a4.pdf_page_width.unwrap() - 595.28).abs() < 0.05);
        assert!((from_a4.pdf_page_height.unwrap() - 841.89).abs() < 0.05);
        assert_eq!(from_a4.pdf_margin, Some(36.0));
        assert_eq!(from_a4.pdf_font_size, Some(12.0));

        // Read stock Calibre custom_size with inch unit
        let from_custom: PdfOutput = serde_json::from_str(
            r#"{"custom_size": "8.5x11", "unit": "inch", "pdf_default_font_size": 11.0}"#,
        )
        .unwrap();
        assert_eq!(from_custom.pdf_page_width, Some(612.0));
        assert_eq!(from_custom.pdf_page_height, Some(792.0));

        // Backward-compatible read of legacy Bindery keys
        let from_legacy: PdfOutput = serde_json::from_str(
            r#"{"pdf_page_width": 500.0, "pdf_page_height": 700.0, "pdf_margin": 40.0, "pdf_font_size": 10.5}"#,
        )
        .unwrap();
        assert_eq!(from_legacy.pdf_page_width, Some(500.0));
        assert_eq!(from_legacy.pdf_page_height, Some(700.0));
        assert_eq!(from_legacy.pdf_margin, Some(40.0));
        assert_eq!(from_legacy.pdf_font_size, Some(10.5));

        // Validation limits accept stock Calibre ranges (>= 72, >= 0, 1..=100)
        let mut bad = Defaults::default();
        bad.pdf_output.pdf_page_width = Some(71.0);
        assert!(bad.validate().is_err());
        bad.pdf_output.pdf_page_width = Some(72.0);
        bad.pdf_output.pdf_margin = Some(-1.0);
        assert!(bad.validate().is_err());
        bad.pdf_output.pdf_margin = Some(0.0);
        bad.pdf_output.pdf_font_size = Some(0.5);
        assert!(bad.validate().is_err());
        bad.pdf_output.pdf_font_size = Some(101.0);
        assert!(bad.validate().is_err());
        bad.pdf_output.pdf_font_size = Some(32.0);
        assert!(bad.validate().is_ok());
        bad.pdf_output.pdf_font_size = Some(100.0);
        assert!(bad.validate().is_ok());

        // Save writes stock Calibre keys and preserves unknown keys in pdf_output.py
        let child = "BINDERY_PDF_PREFS_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion_preferences::tests::search_replace_null_replacement_and_pdf_output_calibre_keys_roundtrip",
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
            conv.join("pdf_output.py"),
            b"json:{\"pdf_serif_family\": \"Georgia\"}",
        )
        .unwrap();
        let pdf = PdfOutput {
            pdf_page_width: Some(500.0),
            pdf_page_height: Some(700.0),
            pdf_margin: Some(36.0),
            pdf_font_size: Some(12.0),
        };
        pdf.save().unwrap();
        let raw_map =
            decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert_eq!(raw_map["pdf_serif_family"], "Georgia");
        assert_eq!(raw_map["custom_size"], "500x700");
        assert_eq!(raw_map["unit"], "point");
        assert_eq!(raw_map["pdf_page_margin_left"], 36.0);
        assert_eq!(raw_map["pdf_page_margin_right"], 36.0);
        assert_eq!(raw_map["pdf_page_margin_top"], 36.0);
        assert_eq!(raw_map["pdf_page_margin_bottom"], 36.0);
        assert_eq!(raw_map["pdf_default_font_size"], 12.0);
        assert!(!raw_map.contains_key("pdf_page_width"));
        assert_eq!(PdfOutput::load().unwrap(), pdf);
    }

    #[test]
    fn pdf_output_save_preserves_paper_size_and_per_side_margins_when_unchanged() {
        let child = "BINDERY_PDF_PRESERVE_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion_preferences::tests::pdf_output_save_preserves_paper_size_and_per_side_margins_when_unchanged",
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
            conv.join("pdf_output.py"),
            b"json:{\"paper_size\": \"a4\", \"custom_size\": \"\", \"pdf_page_margin_left\": 36.0, \"pdf_page_margin_right\": 48.0, \"pdf_page_margin_top\": 72.0, \"pdf_page_margin_bottom\": 60.0, \"pdf_default_font_size\": 11.0}",
        )
        .unwrap();

        // Changing ONLY font size must keep paper_size="a4" (even with empty custom_size) and all 4 per-side margins.
        let mut pdf = PdfOutput::load().unwrap();
        assert_eq!(pdf.pdf_margin, Some(54.0));
        pdf.pdf_font_size = Some(13.0);
        pdf.save().unwrap();
        let raw = decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert_eq!(raw["paper_size"], "a4");
        assert_eq!(raw["custom_size"], "");
        assert_eq!(raw["pdf_page_margin_left"], 36.0);
        assert_eq!(raw["pdf_page_margin_right"], 48.0);
        assert_eq!(raw["pdf_page_margin_top"], 72.0);
        assert_eq!(raw["pdf_page_margin_bottom"], 60.0);
        assert_eq!(raw["pdf_default_font_size"], 13.0);

        // Explicitly changing dimensions and margin overwrites custom_size and all 4 margins.
        pdf.pdf_page_width = Some(500.0);
        pdf.pdf_page_height = Some(700.0);
        pdf.pdf_margin = Some(40.0);
        pdf.save().unwrap();
        let raw2 = decode_recommendations(&fs::read(conv.join("pdf_output.py")).unwrap()).unwrap();
        assert!(!raw2.contains_key("paper_size"));
        assert_eq!(raw2["custom_size"], "500x700");
        assert_eq!(raw2["unit"], "point");
        assert_eq!(raw2["pdf_page_margin_left"], 40.0);
        assert_eq!(raw2["pdf_page_margin_right"], 40.0);
        assert_eq!(raw2["pdf_page_margin_top"], 40.0);
        assert_eq!(raw2["pdf_page_margin_bottom"], 40.0);
    }
}
