//! Read and write calibre's saved general conversion defaults
//! (`look_and_feel`, `page_setup`, `structure_detection`, `search_and_replace`).

use crate::{
    Result,
    kepub_preferences::{load_output, save_output},
};
use bindery_formats::oeb::PipelineOptions;
use serde::{Deserialize, Deserializer, Serialize};

fn null_as_zero<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(0.0))
}

fn null_as_min_line_height<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(120.0))
}

fn null_as_indent<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(1.5))
}

fn null_as_blank_line<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(0.5))
}

fn null_as_margin<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(5.0))
}

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}

fn null_as_true<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(true))
}

fn null_as_original<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "original".into()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookAndFeel {
    #[serde(deserialize_with = "null_as_zero")]
    pub base_font_size: f64,
    pub font_size_mapping: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub disable_font_rescaling: bool,
    #[serde(deserialize_with = "null_as_zero")]
    pub line_height: f64,
    #[serde(deserialize_with = "null_as_min_line_height")]
    pub minimum_line_height: f64,
    #[serde(deserialize_with = "null_as_original")]
    pub change_justification: String,
    #[serde(deserialize_with = "null_as_false")]
    pub remove_paragraph_spacing: bool,
    #[serde(deserialize_with = "null_as_indent")]
    pub remove_paragraph_spacing_indent_size: f64,
    #[serde(deserialize_with = "null_as_false")]
    pub insert_blank_line: bool,
    #[serde(deserialize_with = "null_as_blank_line")]
    pub insert_blank_line_size: f64,
    pub filter_css: Option<String>,
    pub extra_css: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub linearize_tables: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub unsmarten_punctuation: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub smarten_punctuation: bool,
}

impl Default for LookAndFeel {
    fn default() -> Self {
        Self {
            base_font_size: 0.0,
            font_size_mapping: None,
            disable_font_rescaling: false,
            line_height: 0.0,
            minimum_line_height: 120.0,
            change_justification: "original".into(),
            remove_paragraph_spacing: false,
            remove_paragraph_spacing_indent_size: 1.5,
            insert_blank_line: false,
            insert_blank_line_size: 0.5,
            filter_css: None,
            extra_css: None,
            linearize_tables: false,
            unsmarten_punctuation: false,
            smarten_punctuation: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageSetup {
    #[serde(deserialize_with = "null_as_margin")]
    pub margin_top: f64,
    #[serde(deserialize_with = "null_as_margin")]
    pub margin_bottom: f64,
    #[serde(deserialize_with = "null_as_margin")]
    pub margin_left: f64,
    #[serde(deserialize_with = "null_as_margin")]
    pub margin_right: f64,
}

impl Default for PageSetup {
    fn default() -> Self {
        Self {
            margin_top: 5.0,
            margin_bottom: 5.0,
            margin_left: 5.0,
            margin_right: 5.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StructureDetection {
    #[serde(deserialize_with = "null_as_true")]
    pub remove_fake_margins: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub remove_first_image: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub insert_metadata: bool,
}

impl Default for StructureDetection {
    fn default() -> Self {
        Self {
            remove_fake_margins: true,
            remove_first_image: false,
            insert_metadata: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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

/// Combined general conversion preferences stored in Calibre's `conversion/*.py` files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Defaults {
    pub look_and_feel: LookAndFeel,
    pub page_setup: PageSetup,
    pub structure: StructureDetection,
    pub search_replace: SearchAndReplace,
}

impl Defaults {
    pub fn load() -> Result<Self> {
        Ok(Self {
            look_and_feel: load_output("look_and_feel")?,
            page_setup: load_output("page_setup")?,
            structure: load_output("structure_detection")?,
            search_replace: load_output("search_and_replace")?,
        })
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        save_output("look_and_feel", &self.look_and_feel)?;
        save_output("page_setup", &self.page_setup)?;
        save_output("structure_detection", &self.structure)?;
        save_output("search_and_replace", &self.search_replace)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if !matches!(
            self.look_and_feel.change_justification.as_str(),
            "original" | "left" | "justify"
        ) {
            return Err("Justification must be original, left, or justify".into());
        }
        if self.look_and_feel.base_font_size < 0.0 || !self.look_and_feel.base_font_size.is_finite()
        {
            return Err("Base font size must be a non-negative number".into());
        }
        if self.look_and_feel.line_height < 0.0 || !self.look_and_feel.line_height.is_finite() {
            return Err("Line height must be a non-negative number".into());
        }
        if self.look_and_feel.minimum_line_height < 0.0
            || !self.look_and_feel.minimum_line_height.is_finite()
        {
            return Err("Minimum line height must be a non-negative percentage".into());
        }
        if !self
            .look_and_feel
            .remove_paragraph_spacing_indent_size
            .is_finite()
        {
            return Err("Paragraph indent size must be a finite number".into());
        }
        if self.look_and_feel.insert_blank_line_size < 0.0
            || !self.look_and_feel.insert_blank_line_size.is_finite()
        {
            return Err("Blank line size must be a non-negative number".into());
        }
        for (name, val) in [
            ("Top margin", self.page_setup.margin_top),
            ("Bottom margin", self.page_setup.margin_bottom),
            ("Left margin", self.page_setup.margin_left),
            ("Right margin", self.page_setup.margin_right),
        ] {
            if !val.is_finite() {
                return Err(format!("{name} must be a finite number").into());
            }
        }
        if let Some(raw) = self
            .look_and_feel
            .font_size_mapping
            .as_deref()
            .map(str::trim)
            && !raw.is_empty()
        {
            for tok in raw.split(',') {
                let n: f64 = tok
                    .trim()
                    .parse()
                    .map_err(|_| format!("Invalid font size mapping value: {tok:?}"))?;
                if !n.is_finite() || n <= 0.0 {
                    return Err("Font size mapping values must be positive numbers".into());
                }
            }
        }
        let rules = parse_search_replace_rules(&self.search_replace)?;
        for (pat, _) in &rules {
            bindery_formats::oeb::transforms::apply_search_replace(
                "",
                &[(pat.clone(), String::new())],
            )?;
        }
        Ok(())
    }

    pub fn pipeline(&self) -> Result<PipelineOptions> {
        self.validate()?;
        let lf = &self.look_and_feel;
        let ps = &self.page_setup;
        let st = &self.structure;
        let font_size_mapping = lf
            .font_size_mapping
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| p.trim().parse::<f64>().ok())
            .collect();
        let search_replace = parse_search_replace_rules(&self.search_replace)?;
        Ok(PipelineOptions {
            base_font_size: lf.base_font_size,
            font_size_mapping,
            disable_font_rescaling: lf.disable_font_rescaling,
            line_height: lf.line_height,
            minimum_line_height: lf.minimum_line_height,
            margin_top: ps.margin_top,
            margin_bottom: ps.margin_bottom,
            margin_left: ps.margin_left,
            margin_right: ps.margin_right,
            change_justification: lf.change_justification.clone(),
            remove_paragraph_spacing: lf.remove_paragraph_spacing,
            remove_paragraph_spacing_indent_size: lf.remove_paragraph_spacing_indent_size,
            insert_blank_line: lf.insert_blank_line,
            insert_blank_line_size: lf.insert_blank_line_size,
            filter_css: lf.filter_css.clone().unwrap_or_default(),
            extra_css: lf.extra_css.clone().unwrap_or_default(),
            linearize_tables: lf.linearize_tables,
            unsmarten_punctuation: lf.unsmarten_punctuation,
            smarten_punctuation: lf.smarten_punctuation,
            remove_fake_margins: st.remove_fake_margins,
            remove_first_image: st.remove_first_image,
            insert_metadata: st.insert_metadata,
            search_replace,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_calibre_nulls_and_search_replace_json_array_work() {
        let lf: LookAndFeel = serde_json::from_str(
            r#"{"base_font_size":null,"change_justification":null,"disable_font_rescaling":null,"minimum_line_height":null,"filter_css":null}"#,
        )
        .unwrap();
        assert_eq!(lf, LookAndFeel::default());
        let ps: PageSetup = serde_json::from_str(
            r#"{"margin_top":null,"margin_bottom":10,"margin_left":null,"margin_right":null}"#,
        )
        .unwrap();
        assert_eq!(ps.margin_top, 5.0);
        assert_eq!(ps.margin_bottom, 10.0);

        let mut d = Defaults::default();
        d.search_replace.search_replace = Some(r#"[["foo","bar"],["baz","qux"]]"#.into());
        d.search_replace.sr1_search = Some("one".into());
        d.search_replace.sr1_replace = Some("1".into());
        d.search_replace.sr3_search = Some("three".into());
        d.search_replace.sr3_replace = Some("3".into());
        let pipe = d.pipeline().unwrap();
        assert_eq!(
            pipe.search_replace,
            vec![
                ("foo".into(), "bar".into()),
                ("baz".into(), "qux".into()),
                ("three".into(), "3".into()),
                ("one".into(), "1".into()),
            ]
        );
    }

    #[test]
    fn rejects_non_finite_numbers_and_invalid_search_replace_json() {
        let mut d = Defaults::default();
        d.page_setup.margin_top = f64::NAN;
        assert!(d.validate().is_err());
        d.page_setup.margin_top = 5.0;
        d.look_and_feel.insert_blank_line_size = -1.0;
        assert!(d.validate().is_err());
        d.look_and_feel.insert_blank_line_size = 0.5;
        d.search_replace.search_replace = Some("not-json".into());
        assert!(d.validate().is_err());
    }
}
