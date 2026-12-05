//! Read and write calibre's saved general conversion defaults
//! (`look_and_feel`, `page_setup`, `structure_detection`, `search_and_replace`).

use crate::{
    Result,
    kepub_preferences::{load_output, save_output},
};
use calibre_formats::oeb::PipelineOptions;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookAndFeel {
    pub base_font_size: f64,
    pub font_size_mapping: Option<String>,
    pub disable_font_rescaling: bool,
    pub line_height: f64,
    pub minimum_line_height: f64,
    pub change_justification: String,
    pub remove_paragraph_spacing: bool,
    pub remove_paragraph_spacing_indent_size: f64,
    pub insert_blank_line: bool,
    pub insert_blank_line_size: f64,
    pub filter_css: Option<String>,
    pub extra_css: Option<String>,
    pub linearize_tables: bool,
    pub unsmarten_punctuation: bool,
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
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub margin_left: f64,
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
    pub remove_fake_margins: bool,
    pub remove_first_image: bool,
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
    pub sr1_search: Option<String>,
    pub sr1_replace: Option<String>,
    pub sr2_search: Option<String>,
    pub sr2_replace: Option<String>,
    pub sr3_search: Option<String>,
    pub sr3_replace: Option<String>,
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
        for &(pat, _) in &[
            (self.search_replace.sr1_search.as_deref(), 1),
            (self.search_replace.sr2_search.as_deref(), 2),
            (self.search_replace.sr3_search.as_deref(), 3),
        ] {
            if let Some(p) = pat.filter(|s| !s.is_empty()) {
                calibre_formats::oeb::transforms::apply_search_replace(
                    "",
                    &[(p.into(), String::new())],
                )?;
            }
        }
        Ok(())
    }

    pub fn pipeline(&self) -> Result<PipelineOptions> {
        self.validate()?;
        let lf = &self.look_and_feel;
        let ps = &self.page_setup;
        let st = &self.structure;
        let sr = &self.search_replace;
        let font_size_mapping = lf
            .font_size_mapping
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter_map(|p| p.trim().parse::<f64>().ok())
            .collect();
        let mut search_replace = Vec::new();
        for (pat, rep) in [
            (&sr.sr1_search, &sr.sr1_replace),
            (&sr.sr2_search, &sr.sr2_replace),
            (&sr.sr3_search, &sr.sr3_replace),
        ] {
            if let Some(p) = pat.as_deref().filter(|s| !s.is_empty()) {
                search_replace.push((p.to_owned(), rep.clone().unwrap_or_default()));
            }
        }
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
