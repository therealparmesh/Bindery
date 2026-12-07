//! Read and write calibre's saved conversion defaults (`look_and_feel` and
//! `search_and_replace`) used by `ebook-rs`'s conversion pipeline.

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
    pub fn load() -> Result<Self> {
        load_output("look_and_feel")
    }

    pub fn save(&self) -> Result<()> {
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
    pub fn load() -> Result<Self> {
        load_output("search_and_replace")
    }

    pub fn save(&self) -> Result<()> {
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
        let pairs: Vec<(String, String)> = serde_json::from_str(raw)
            .map_err(|e| format!("Invalid search_replace JSON list: {e}"))?;
        for (pat, rep) in pairs {
            if !pat.is_empty() {
                rules.push((pat, rep));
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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

impl PdfOutput {
    pub fn load() -> Result<Self> {
        load_output("pdf_output")
    }

    pub fn save(&self) -> Result<()> {
        let mut remove = Vec::new();
        if self.pdf_page_width.is_none() {
            remove.push("pdf_page_width");
        }
        if self.pdf_page_height.is_none() {
            remove.push("pdf_page_height");
        }
        if self.pdf_margin.is_none() {
            remove.push("pdf_margin");
        }
        if self.pdf_font_size.is_none() {
            remove.push("pdf_font_size");
        }
        save_output_removing("pdf_output", self, &remove)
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
        if !font.is_finite() || !(4.0..=72.0).contains(&font) {
            return Err("PDF font size must be between 4 and 72 pt.".into());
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
        self.validate()?;
        if load_output::<LookAndFeel>("look_and_feel").unwrap_or_default() != self.look_and_feel {
            self.look_and_feel.save()?;
        }
        if !load_output::<SearchAndReplace>("search_and_replace")
            .unwrap_or_default()
            .semantically_eq(&self.search_replace)
        {
            self.search_replace.save()?;
        }
        if load_output::<PdfOutput>("pdf_output").unwrap_or_default() != self.pdf_output {
            self.pdf_output.save()?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.pdf_output.validate()?;
        let rules = parse_search_replace_rules(&self.search_replace)?;
        for (pat, _) in &rules {
            if !pat.is_empty() {
                regex::Regex::new(pat)
                    .map_err(|e| format!("Invalid search/replace regex {pat:?}: {e}"))?;
            }
        }
        Ok(())
    }

    pub fn convert_options(&self) -> Result<ConvertOptions> {
        self.validate()?;
        let lf = &self.look_and_feel;
        let pdf = &self.pdf_output;
        let search_replace = parse_search_replace_rules(&self.search_replace)?;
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
    let dir = config_dir()
        .ok_or("No Bindery settings directory")?
        .join("conversion");
    fs::create_dir_all(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!(
            ".bindery-{}.lock",
            name.trim_end_matches("_output")
        )))?;
    lock.lock()?;
    let dest = dir.join(format!("{name}.py"));
    let mut existing = decode_recommendations(&contents(&dest)?)?;
    for key in remove_keys {
        existing.remove(*key);
    }
    if let Value::Object(v) = serde_json::to_value(prefs)? {
        existing.extend(v);
    }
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
        bad_pdf.pdf_output.pdf_font_size = Some(100.0);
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
}
