//! Read and write calibre's saved conversion defaults (`look_and_feel`, `page_setup`,
//! `structure_detection`, `search_and_replace`, `heuristics`, `toc`, and format outputs).

use crate::{
    Result,
    kepub_preferences::{load_output, save_output},
};
use bindery_formats::oeb::PipelineOptions;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

fn null_as_empty<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

fn none_as_empty_str<S: Serializer>(
    value: &Option<String>,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(value.as_deref().unwrap_or(""))
}

fn null_as_unwrap_factor<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(0.4))
}

fn null_as_toc_threshold<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(6))
}

fn null_as_max_toc_links<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(50))
}

fn null_as_mobi_type<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "old".into()))
}

fn null_as_pdoc<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "[PDOC]".into()))
}

fn null_as_docx_page_size<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "letter".into()))
}

fn null_as_docx_margin<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(72.0))
}

fn null_as_fb2_sectionize<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "files".into()))
}

fn null_as_fb2_genre<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "antique".into()))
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

impl LookAndFeel {
    pub fn load() -> Result<Self> {
        load_output("look_and_feel")
    }

    pub fn save(&self) -> Result<()> {
        save_output("look_and_feel", self)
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

impl PageSetup {
    pub fn load() -> Result<Self> {
        load_output("page_setup")
    }

    pub fn save(&self) -> Result<()> {
        save_output("page_setup", self)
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

impl StructureDetection {
    pub fn load() -> Result<Self> {
        load_output("structure_detection")
    }

    pub fn save(&self) -> Result<()> {
        save_output("structure_detection", self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Heuristics {
    #[serde(deserialize_with = "null_as_false")]
    pub enable_heuristics: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub markup_chapter_headings: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub italicize_common_cases: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub fix_indents: bool,
    #[serde(deserialize_with = "null_as_unwrap_factor")]
    pub html_unwrap_factor: f64,
    #[serde(deserialize_with = "null_as_true")]
    pub unwrap_lines: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub delete_blank_paragraphs: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub format_scene_breaks: bool,
    #[serde(deserialize_with = "null_as_empty")]
    pub replace_scene_breaks: String,
    #[serde(deserialize_with = "null_as_true")]
    pub dehyphenate: bool,
    #[serde(deserialize_with = "null_as_true")]
    pub renumber_headings: bool,
}

impl Default for Heuristics {
    fn default() -> Self {
        Self {
            enable_heuristics: false,
            markup_chapter_headings: true,
            italicize_common_cases: true,
            fix_indents: true,
            html_unwrap_factor: 0.4,
            unwrap_lines: true,
            delete_blank_paragraphs: true,
            format_scene_breaks: true,
            replace_scene_breaks: String::new(),
            dehyphenate: true,
            renumber_headings: true,
        }
    }
}

impl Heuristics {
    pub fn load() -> Result<Self> {
        load_output("heuristics")
    }

    pub fn save(&self) -> Result<()> {
        save_output("heuristics", self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Toc {
    pub level1_toc: Option<String>,
    pub level2_toc: Option<String>,
    pub level3_toc: Option<String>,
    #[serde(deserialize_with = "null_as_toc_threshold")]
    pub toc_threshold: i32,
    #[serde(deserialize_with = "null_as_max_toc_links")]
    pub max_toc_links: i32,
    #[serde(deserialize_with = "null_as_false")]
    pub no_chapters_in_toc: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub use_auto_toc: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub duplicate_links_in_toc: bool,
    pub toc_filter: Option<String>,
}

impl Default for Toc {
    fn default() -> Self {
        Self {
            level1_toc: None,
            level2_toc: None,
            level3_toc: None,
            toc_threshold: 6,
            max_toc_links: 50,
            no_chapters_in_toc: false,
            use_auto_toc: false,
            duplicate_links_in_toc: false,
            toc_filter: None,
        }
    }
}

impl Toc {
    pub fn load() -> Result<Self> {
        load_output("toc")
    }

    pub fn save(&self) -> Result<()> {
        save_output("toc", self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Azw3Output {
    #[serde(deserialize_with = "null_as_false")]
    pub no_inline_toc: bool,
    pub toc_title: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub mobi_toc_at_start: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub dont_compress: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub share_not_sync: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub prefer_author_sort: bool,
}

impl Azw3Output {
    pub fn load() -> Result<Self> {
        load_output("azw3_output")
    }

    pub fn save(&self) -> Result<()> {
        save_output("azw3_output", self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MobiOutput {
    #[serde(deserialize_with = "null_as_mobi_type")]
    pub mobi_file_type: String,
    #[serde(deserialize_with = "null_as_false")]
    pub no_inline_toc: bool,
    pub toc_title: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub mobi_toc_at_start: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub dont_compress: bool,
    #[serde(deserialize_with = "null_as_pdoc")]
    pub personal_doc: String,
    #[serde(deserialize_with = "null_as_false")]
    pub share_not_sync: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub prefer_author_sort: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub mobi_ignore_margins: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub mobi_keep_original_images: bool,
}

impl Default for MobiOutput {
    fn default() -> Self {
        Self {
            mobi_file_type: "old".into(),
            no_inline_toc: false,
            toc_title: None,
            mobi_toc_at_start: false,
            dont_compress: false,
            personal_doc: "[PDOC]".into(),
            share_not_sync: false,
            prefer_author_sort: false,
            mobi_ignore_margins: false,
            mobi_keep_original_images: false,
        }
    }
}

impl MobiOutput {
    pub fn load() -> Result<Self> {
        load_output("mobi_output")
    }

    pub fn save(&self) -> Result<()> {
        save_output("mobi_output", self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocxOutput {
    #[serde(deserialize_with = "null_as_docx_page_size")]
    pub docx_page_size: String,
    pub docx_custom_page_size: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    pub docx_no_cover: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub docx_no_toc: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub docx_preserve_spaces: bool,
    #[serde(deserialize_with = "null_as_docx_margin")]
    pub docx_page_margin_left: f64,
    #[serde(deserialize_with = "null_as_docx_margin")]
    pub docx_page_margin_top: f64,
    #[serde(deserialize_with = "null_as_docx_margin")]
    pub docx_page_margin_right: f64,
    #[serde(deserialize_with = "null_as_docx_margin")]
    pub docx_page_margin_bottom: f64,
}

impl Default for DocxOutput {
    fn default() -> Self {
        Self {
            docx_page_size: "letter".into(),
            docx_custom_page_size: None,
            docx_no_cover: false,
            docx_no_toc: false,
            docx_preserve_spaces: false,
            docx_page_margin_left: 72.0,
            docx_page_margin_top: 72.0,
            docx_page_margin_right: 72.0,
            docx_page_margin_bottom: 72.0,
        }
    }
}

impl DocxOutput {
    pub fn load() -> Result<Self> {
        load_output("docx_output")
    }

    pub fn save(&self) -> Result<()> {
        save_output("docx_output", self)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fb2Output {
    #[serde(deserialize_with = "null_as_fb2_sectionize")]
    pub sectionize: String,
    #[serde(deserialize_with = "null_as_fb2_genre")]
    pub fb2_genre: String,
}

impl Default for Fb2Output {
    fn default() -> Self {
        Self {
            sectionize: "files".into(),
            fb2_genre: "antique".into(),
        }
    }
}

impl Fb2Output {
    pub fn load() -> Result<Self> {
        load_output("fb2_output")
    }

    pub fn save(&self) -> Result<()> {
        save_output("fb2_output", self)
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
        if load_output::<LookAndFeel>("look_and_feel").unwrap_or_default() != self.look_and_feel {
            save_output("look_and_feel", &self.look_and_feel)?;
        }
        if load_output::<PageSetup>("page_setup").unwrap_or_default() != self.page_setup {
            save_output("page_setup", &self.page_setup)?;
        }
        if load_output::<StructureDetection>("structure_detection").unwrap_or_default()
            != self.structure
        {
            save_output("structure_detection", &self.structure)?;
        }
        if !load_output::<SearchAndReplace>("search_and_replace")
            .unwrap_or_default()
            .semantically_eq(&self.search_replace)
        {
            save_output("search_and_replace", &self.search_replace)?;
        }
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

    #[test]
    fn saves_only_modified_sections_and_supports_extended_conversion_files() {
        let child = "BINDERY_CONV_PREFS_CHILD";
        if std::env::var_os(child).is_none() {
            let cfg = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "conversion_preferences::tests::saves_only_modified_sections_and_supports_extended_conversion_files",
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

        // Modifying only look_and_feel must not create untouched page_setup / search_and_replace files.
        let mut d = Defaults::load().unwrap();
        d.look_and_feel.base_font_size = 11.0;
        d.save().unwrap();
        assert!(conv.join("look_and_feel.py").is_file());
        assert!(!conv.join("page_setup.py").exists());
        assert!(!conv.join("structure_detection.py").exists());
        assert!(!conv.join("search_and_replace.py").exists());

        // SearchAndReplace serializes None sr1_search/sr1_replace as empty strings.
        let sr = SearchAndReplace {
            sr1_search: Some("old".into()),
            ..Default::default()
        };
        sr.save().unwrap();
        let raw_sr = std::fs::read(conv.join("search_and_replace.py")).unwrap();
        assert!(raw_sr.starts_with(b"json:"));
        let sr_map = crate::kepub_preferences::decode_recommendations(&raw_sr).unwrap();
        assert_eq!(sr_map["sr1_search"], "old");
        assert_eq!(sr_map["sr1_replace"], "");
        assert_eq!(sr_map["sr2_search"], "");

        // Extended conversion preference files preserve unknown keys and use `json:` prefix.
        for name in [
            "heuristics",
            "toc",
            "azw3_output",
            "mobi_output",
            "docx_output",
            "fb2_output",
        ] {
            std::fs::write(
                conv.join(format!("{name}.py")),
                b"json:{\"preserve_me\": \"yes\"}",
            )
            .unwrap();
        }
        let mut h = Heuristics::load().unwrap();
        h.enable_heuristics = true;
        h.save().unwrap();
        assert!(Heuristics::load().unwrap().enable_heuristics);

        let mut toc = Toc::load().unwrap();
        toc.max_toc_links = 100;
        toc.save().unwrap();
        assert_eq!(Toc::load().unwrap().max_toc_links, 100);

        let mut azw3 = Azw3Output::load().unwrap();
        azw3.no_inline_toc = true;
        azw3.save().unwrap();
        assert!(Azw3Output::load().unwrap().no_inline_toc);

        let mut mobi = MobiOutput::load().unwrap();
        mobi.mobi_file_type = "both".into();
        mobi.save().unwrap();
        assert_eq!(MobiOutput::load().unwrap().mobi_file_type, "both");

        let mut docx = DocxOutput::load().unwrap();
        docx.docx_page_size = "a4".into();
        docx.save().unwrap();
        assert_eq!(DocxOutput::load().unwrap().docx_page_size, "a4");

        let mut fb2 = Fb2Output::load().unwrap();
        fb2.sectionize = "toc".into();
        fb2.save().unwrap();
        assert_eq!(Fb2Output::load().unwrap().sectionize, "toc");

        for name in [
            "heuristics",
            "toc",
            "azw3_output",
            "mobi_output",
            "docx_output",
            "fb2_output",
        ] {
            let raw = std::fs::read(conv.join(format!("{name}.py"))).unwrap();
            assert!(raw.starts_with(b"json:"));
            let map = crate::kepub_preferences::decode_recommendations(&raw).unwrap();
            assert_eq!(map["preserve_me"], "yes");
        }
    }
}
