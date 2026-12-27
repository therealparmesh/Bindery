//! Read and write calibre's saved conversion defaults (`look_and_feel`,
//! `search_and_replace`, and `pdf_output`) used by `ebook-rs`'s conversion pipeline.

use crate::{Result, preferences::config_dir};
use bindery_formats::ConvertOptions;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::{fs, io::ErrorKind, path::Path};

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}

fn finite_opt_f32<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<f32>, D::Error> {
    Ok(Option::<f64>::deserialize(d)?
        .filter(|v| v.is_finite())
        .map(|v| v as f32))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct LookAndFeel {
    #[serde(deserialize_with = "null_as_false")]
    remove_paragraph_spacing: bool,
    #[serde(deserialize_with = "finite_opt_f32")]
    remove_paragraph_spacing_indent_size: Option<f32>,
    extra_css: Option<String>,
    #[serde(deserialize_with = "null_as_false")]
    smarten_punctuation: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct SearchAndReplace {
    /// Calibre 9.20 GUI JSON-encoded array of `[pattern, replacement]` pairs.
    search_replace: Option<String>,
    sr1_search: Option<String>,
    sr1_replace: Option<String>,
    sr2_search: Option<String>,
    sr2_replace: Option<String>,
    sr3_search: Option<String>,
    sr3_replace: Option<String>,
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
        "executive" => Some((540.0, 720.0)),
        "tabloid" => Some((792.0, 1224.0)),
        "ledger" => Some((1224.0, 792.0)),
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
        _ => 1.0,
    }
}

fn parse_custom_size(raw: &str, unit: Option<&str>) -> Option<(f32, f32)> {
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let parse_dim = |s: &str| s.trim().replace(',', ".").parse::<f32>().ok();
    let w = parse_dim(w)?;
    let h = parse_dim(h)?;
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let scale = unit_to_points(unit);
    Some((w * scale, h * scale))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct PageSetup {
    #[serde(deserialize_with = "finite_opt_f32")]
    margin_left: Option<f32>,
    #[serde(deserialize_with = "finite_opt_f32")]
    margin_right: Option<f32>,
    #[serde(deserialize_with = "finite_opt_f32")]
    margin_top: Option<f32>,
    #[serde(deserialize_with = "finite_opt_f32")]
    margin_bottom: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct KepubOutput {
    #[serde(deserialize_with = "null_as_false")]
    kepub_prefer_justification: bool,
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
struct PdfOutput {
    pdf_page_width: Option<f32>,
    pdf_page_height: Option<f32>,
    pdf_margin: Option<f32>,
    pdf_margin_left: Option<f32>,
    pdf_margin_right: Option<f32>,
    pdf_margin_top: Option<f32>,
    pdf_margin_bottom: Option<f32>,
    pdf_font_size: Option<f32>,
    pdf_page_numbers: bool,
    pdf_header_template: Option<String>,
    pdf_footer_template: Option<String>,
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
        let raw_left = f32_key("pdf_page_margin_left");
        let raw_right = f32_key("pdf_page_margin_right");
        let raw_top = f32_key("pdf_page_margin_top");
        let raw_bottom = f32_key("pdf_page_margin_bottom");
        let any_side =
            raw_left.is_some() || raw_right.is_some() || raw_top.is_some() || raw_bottom.is_some();
        let (pdf_margin_left, pdf_margin_right, pdf_margin_top, pdf_margin_bottom, pdf_margin) =
            if any_side {
                let l = raw_left.unwrap_or(72.0);
                let r = raw_right.unwrap_or(72.0);
                let t = raw_top.unwrap_or(72.0);
                let b = raw_bottom.unwrap_or(72.0);
                (
                    Some(l),
                    Some(r),
                    Some(t),
                    Some(b),
                    Some((l + r + t + b) / 4.0),
                )
            } else {
                (None, None, None, None, f32_key("pdf_margin"))
            };
        // Calibre stores `pdf_default_font_size` in CSS px (default 20px = 15pt at 96 dpi);
        // legacy Bindery `pdf_font_size` is already in typographic points.
        let pdf_font_size = f32_key("pdf_default_font_size")
            .map(|px| ((f64::from(px) * 0.75 * 10.0).round() / 10.0) as f32)
            .or_else(|| f32_key("pdf_font_size"));
        let pdf_page_numbers = map
            .get("pdf_page_numbers")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let pdf_header_template = map
            .get("pdf_header_template")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let pdf_footer_template = map
            .get("pdf_footer_template")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Self {
            pdf_page_width: width,
            pdf_page_height: height,
            pdf_margin,
            pdf_margin_left,
            pdf_margin_right,
            pdf_margin_top,
            pdf_margin_bottom,
            pdf_font_size,
            pdf_page_numbers,
            pdf_header_template,
            pdf_footer_template,
        }
    }

    fn apply_page_setup(&mut self, ps: &PageSetup) {
        let mut changed = false;
        for (side, fallback) in [
            (&mut self.pdf_margin_left, ps.margin_left),
            (&mut self.pdf_margin_right, ps.margin_right),
            (&mut self.pdf_margin_top, ps.margin_top),
            (&mut self.pdf_margin_bottom, ps.margin_bottom),
        ] {
            if let Some(cur) = *side {
                if cur < 0.0 {
                    *side = Some(0.0);
                    changed = true;
                } else if cur == 0.0 {
                    let val = fallback.filter(|v| v.is_finite()).unwrap_or(5.0).max(0.0);
                    *side = Some(val);
                    changed = true;
                }
            }
        }
        if let Some(m) = self.pdf_margin
            && m < 0.0
        {
            self.pdf_margin = Some(0.0);
        }
        if changed {
            let l = self.pdf_margin_left.unwrap_or(72.0);
            let r = self.pdf_margin_right.unwrap_or(72.0);
            let t = self.pdf_margin_top.unwrap_or(72.0);
            let b = self.pdf_margin_bottom.unwrap_or(72.0);
            self.pdf_margin = Some((l + r + t + b) / 4.0);
        }
    }

    fn page_size(&self) -> PdfPageSize {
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
        let left = self
            .pdf_margin_left
            .or(self.pdf_margin)
            .unwrap_or(72.0)
            .max(0.0);
        let right = self
            .pdf_margin_right
            .or(self.pdf_margin)
            .unwrap_or(72.0)
            .max(0.0);
        let top = self
            .pdf_margin_top
            .or(self.pdf_margin)
            .unwrap_or(72.0)
            .max(0.0);
        let bottom = self
            .pdf_margin_bottom
            .or(self.pdf_margin)
            .unwrap_or(72.0)
            .max(0.0);
        let font = self.pdf_font_size.unwrap_or(15.0);
        if !width.is_finite() || width < 72.0 {
            return Err("PDF page width must be at least 72 pt.".into());
        }
        if !height.is_finite() || height < 72.0 {
            return Err("PDF page height must be at least 72 pt.".into());
        }
        if left + right >= width || top + bottom >= height {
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
    look_and_feel: LookAndFeel,
    search_replace: SearchAndReplace,
    page_setup: PageSetup,
    pdf_output: PdfOutput,
    kepub_output: KepubOutput,
}

impl Defaults {
    pub(crate) fn load() -> Result<Self> {
        let pdf_output: PdfOutput = load_output("pdf_output")?;
        let page_setup = load_output::<PageSetup>("page_setup").unwrap_or_default();
        Ok(Self {
            look_and_feel: load_output("look_and_feel")?,
            search_replace: load_output("search_and_replace")?,
            page_setup,
            pdf_output,
            kepub_output: load_output("kepub_output").unwrap_or_default(),
        })
    }

    /// Overlay per-book `PIPE` conversion options stored in `metadata.db`'s
    /// `conversion_options` table onto global defaults.
    pub(crate) fn apply_book_pipe_options(&mut self, raw: &[u8]) {
        let unwrapped = unwrap_pickle_bytes(raw);
        let Ok(map) = decode_recommendations(unwrapped) else {
            return;
        };
        if map.is_empty() {
            return;
        }
        let val = Value::Object(map.clone());
        if let Ok(lf) = serde_json::from_value::<LookAndFeel>(val.clone()) {
            if map.contains_key("remove_paragraph_spacing") {
                self.look_and_feel.remove_paragraph_spacing = lf.remove_paragraph_spacing;
            }
            if map.contains_key("remove_paragraph_spacing_indent_size") {
                self.look_and_feel.remove_paragraph_spacing_indent_size =
                    lf.remove_paragraph_spacing_indent_size;
            }
            if map.contains_key("extra_css") {
                self.look_and_feel.extra_css = lf.extra_css;
            }
            if map.contains_key("smarten_punctuation") {
                self.look_and_feel.smarten_punctuation = lf.smarten_punctuation;
            }
        }
        if let Ok(sr) = serde_json::from_value::<SearchAndReplace>(val.clone()) {
            if map.contains_key("search_replace") {
                self.search_replace.search_replace = sr.search_replace;
            }
            if map.contains_key("sr1_search") {
                self.search_replace.sr1_search = sr.sr1_search;
            }
            if map.contains_key("sr1_replace") {
                self.search_replace.sr1_replace = sr.sr1_replace;
            }
            if map.contains_key("sr2_search") {
                self.search_replace.sr2_search = sr.sr2_search;
            }
            if map.contains_key("sr2_replace") {
                self.search_replace.sr2_replace = sr.sr2_replace;
            }
            if map.contains_key("sr3_search") {
                self.search_replace.sr3_search = sr.sr3_search;
            }
            if map.contains_key("sr3_replace") {
                self.search_replace.sr3_replace = sr.sr3_replace;
            }
        }
        if let Ok(kp) = serde_json::from_value::<KepubOutput>(val.clone())
            && map.contains_key("kepub_prefer_justification")
        {
            self.kepub_output.kepub_prefer_justification = kp.kepub_prefer_justification;
        }
        let pdf_over = PdfOutput::from_map(&map);
        if pdf_over.pdf_page_width.is_some() {
            self.pdf_output.pdf_page_width = pdf_over.pdf_page_width;
        }
        if pdf_over.pdf_page_height.is_some() {
            self.pdf_output.pdf_page_height = pdf_over.pdf_page_height;
        }
        let f32_key = |k: &str| {
            map.get(k)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| v as f32)
        };
        let pipe_left = f32_key("pdf_page_margin_left");
        let pipe_right = f32_key("pdf_page_margin_right");
        let pipe_top = f32_key("pdf_page_margin_top");
        let pipe_bottom = f32_key("pdf_page_margin_bottom");
        if pipe_left.is_some()
            || pipe_right.is_some()
            || pipe_top.is_some()
            || pipe_bottom.is_some()
        {
            let fallback = self.pdf_output.pdf_margin.unwrap_or(72.0);
            let l = pipe_left
                .or(self.pdf_output.pdf_margin_left)
                .unwrap_or(fallback);
            let r = pipe_right
                .or(self.pdf_output.pdf_margin_right)
                .unwrap_or(fallback);
            let t = pipe_top
                .or(self.pdf_output.pdf_margin_top)
                .unwrap_or(fallback);
            let b = pipe_bottom
                .or(self.pdf_output.pdf_margin_bottom)
                .unwrap_or(fallback);
            self.pdf_output.pdf_margin_left = Some(l);
            self.pdf_output.pdf_margin_right = Some(r);
            self.pdf_output.pdf_margin_top = Some(t);
            self.pdf_output.pdf_margin_bottom = Some(b);
            self.pdf_output.pdf_margin = Some((l + r + t + b) / 4.0);
        } else if let Some(m) = f32_key("pdf_margin") {
            self.pdf_output.pdf_margin = Some(m);
            self.pdf_output.pdf_margin_left = None;
            self.pdf_output.pdf_margin_right = None;
            self.pdf_output.pdf_margin_top = None;
            self.pdf_output.pdf_margin_bottom = None;
        }
        if pdf_over.pdf_font_size.is_some() {
            self.pdf_output.pdf_font_size = pdf_over.pdf_font_size;
        }
        if map.contains_key("pdf_page_numbers") {
            self.pdf_output.pdf_page_numbers = pdf_over.pdf_page_numbers;
        }
        if map.contains_key("pdf_header_template") {
            self.pdf_output.pdf_header_template = pdf_over.pdf_header_template;
        }
        if map.contains_key("pdf_footer_template") {
            self.pdf_output.pdf_footer_template = pdf_over.pdf_footer_template;
        }
        if let Ok(ps) = serde_json::from_value::<PageSetup>(val) {
            if let Some(v) = ps.margin_left {
                self.page_setup.margin_left = Some(v);
            }
            if let Some(v) = ps.margin_right {
                self.page_setup.margin_right = Some(v);
            }
            if let Some(v) = ps.margin_top {
                self.page_setup.margin_top = Some(v);
            }
            if let Some(v) = ps.margin_bottom {
                self.page_setup.margin_bottom = Some(v);
            }
        }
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
        let rules = parse_search_replace_rules(&self.search_replace)?;
        Ok(rules
            .into_iter()
            .filter(|(pat, _)| {
                regex::RegexBuilder::new(pat)
                    .multi_line(true)
                    .build()
                    .is_ok()
            })
            .collect())
    }

    #[cfg(test)]
    pub(crate) fn convert_options(&self) -> Result<ConvertOptions> {
        self.convert_options_for("pdf")
    }

    pub(crate) fn convert_options_for(&self, dest_ext: &str) -> Result<ConvertOptions> {
        let mut resolved_pdf = self.pdf_output.clone();
        resolved_pdf.apply_page_setup(&self.page_setup);
        if dest_ext.eq_ignore_ascii_case("pdf") {
            resolved_pdf.validate()?;
        }
        let search_replace = self.validated_search_replace()?;
        let lf = &self.look_and_feel;
        let pdf = &resolved_pdf;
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
            remove_paragraph_spacing_indent_size: lf.remove_paragraph_spacing_indent_size,
            search_replace,
            pdf_page_width: pdf.pdf_page_width,
            pdf_page_height: pdf.pdf_page_height,
            pdf_margin: pdf.pdf_margin.map(|m| m.max(0.0)),
            pdf_margin_left: pdf.pdf_margin_left.map(|m| m.max(0.0)),
            pdf_margin_right: pdf.pdf_margin_right.map(|m| m.max(0.0)),
            pdf_margin_top: pdf.pdf_margin_top.map(|m| m.max(0.0)),
            pdf_margin_bottom: pdf.pdf_margin_bottom.map(|m| m.max(0.0)),
            pdf_font_size: pdf.pdf_font_size,
            pdf_page_numbers: pdf.pdf_page_numbers,
            pdf_header_template: pdf.pdf_header_template.clone(),
            pdf_footer_template: pdf.pdf_footer_template.clone(),
            kepub_prefer_justification: self.kepub_output.kepub_prefer_justification,
            ..Default::default()
        })
    }
}

/// Unwrap Python pickle string/bytes envelopes (protocols 2-5) used by Calibre's
/// `conversion_options.data` column for `PIPE` rows, returning the inner bytes.
fn unwrap_pickle_bytes(data: &[u8]) -> &[u8] {
    if data.len() < 4 || data[0] != 0x80 || !(2..=5).contains(&data[1]) {
        return data;
    }
    let mut i = 2usize;
    // Skip optional protocol 4+ FRAME opcode (0x95 + 8-byte LE frame size).
    if data.get(i) == Some(&0x95)
        && let Some(next) = i.checked_add(9)
        && data.len() >= next
    {
        i = next;
    }
    let Some(&op) = data.get(i) else {
        return data;
    };
    let Some(next) = i.checked_add(1) else {
        return data;
    };
    i = next;
    let payload_len = match op {
        // SHORT_BINSTRING (U), SHORT_BINBYTES (C), SHORT_BINUNICODE (0x8c): 1-byte length
        b'U' | b'C' | 0x8c => {
            let Some(&n) = data.get(i) else {
                return data;
            };
            let Some(next) = i.checked_add(1) else {
                return data;
            };
            i = next;
            n as usize
        }
        // BINSTRING (T), BINBYTES (B), BINUNICODE (X): 4-byte LE length
        b'T' | b'B' | b'X' => {
            let Some(end) = i.checked_add(4) else {
                return data;
            };
            let Some(len_bytes) = data.get(i..end) else {
                return data;
            };
            let n = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            i = end;
            n
        }
        // BINBYTES8 (0x8e), BINUNICODE8 (0x8d): 8-byte LE length
        0x8d | 0x8e => {
            let Some(end) = i.checked_add(8) else {
                return data;
            };
            let Some(len_bytes) = data.get(i..end) else {
                return data;
            };
            let n = u64::from_le_bytes(len_bytes.try_into().unwrap());
            let Ok(n) = usize::try_from(n) else {
                return data;
            };
            i = end;
            n
        }
        _ => return data,
    };
    let Some(end) = i.checked_add(payload_len) else {
        return data;
    };
    data.get(i..end).unwrap_or(data)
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
    crate::preferences::write_json_atomic(&dir, &dest, b"json:", &existing)?;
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
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let trimmed = data.trim_ascii();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    if let Some(json) = trimmed.strip_prefix(b"json:") {
        return Ok(serde_json::from_slice(json)?);
    }
    let raw = std::str::from_utf8(trimmed)?;
    match crate::preferences::parse_py_literal(raw)? {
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
    fn skips_invalid_search_replace_regexes_and_validates_pdf_limits_for_pdf_only() {
        let mut d = Defaults::default();
        d.search_replace.search_replace = Some("not-json".into());
        assert!(d.convert_options().is_err());

        d.search_replace.search_replace = None;
        // Invalid/Python-only regexes are skipped cleanly instead of aborting conversion.
        d.search_replace.sr1_search = Some("[unclosed".into());
        d.search_replace.sr2_search = Some("(?<=foo)bar".into());
        d.search_replace.sr3_search = Some("valid".into());
        d.search_replace.sr3_replace = Some("ok".into());
        let opts = d.convert_options_for("epub").unwrap();
        assert_eq!(opts.search_replace, vec![("valid".into(), "ok".into())]);

        let mut bad_pdf = Defaults::default();
        bad_pdf.pdf_output.pdf_page_width = Some(50.0);
        assert!(bad_pdf.convert_options_for("pdf").is_err());
        assert!(bad_pdf.convert_options_for("epub").is_ok());
        bad_pdf.pdf_output.pdf_page_width = Some(400.0);
        bad_pdf.pdf_output.pdf_margin = Some(250.0);
        assert!(bad_pdf.convert_options_for("pdf").is_err());
        bad_pdf.pdf_output.pdf_margin = Some(36.0);
        bad_pdf.pdf_output.pdf_font_size = Some(101.0);
        assert!(bad_pdf.convert_options_for("pdf").is_err());
        assert!(bad_pdf.convert_options_for("epub").is_ok());
    }

    #[test]
    fn save_preferences_writes_calibre_keys_and_preserves_other_settings() {
        if !crate::run_with_isolated_config(
            "conversion_preferences::tests::save_preferences_writes_calibre_keys_and_preserves_other_settings",
            "BINDERY_CONV_PREFS_CHILD",
        ) {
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
            Defaults::load().unwrap().pdf_output.page_size(),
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
                "pdf_default_font_size": 16.0,
                "pdf_page_numbers": true,
                "pdf_header_template": "<p>_TITLE_</p>"
            }"#,
        )
        .unwrap();
        assert_eq!(from_a4.page_size(), PdfPageSize::A4);
        assert_eq!(from_a4.pdf_margin, Some(36.0));
        assert_eq!(from_a4.pdf_margin_left, Some(36.0));
        assert_eq!(from_a4.pdf_margin_right, Some(36.0));
        assert_eq!(from_a4.pdf_margin_top, Some(36.0));
        assert_eq!(from_a4.pdf_margin_bottom, Some(36.0));
        assert_eq!(from_a4.pdf_font_size, Some(12.0));
        assert!(from_a4.pdf_page_numbers);
        assert_eq!(
            from_a4.pdf_header_template.as_deref(),
            Some("<p>_TITLE_</p>")
        );

        let from_custom: PdfOutput = serde_json::from_str(
            r#"{"custom_size": "6x9", "unit": "inch", "pdf_default_font_size": 20.0}"#,
        )
        .unwrap();
        assert_eq!(from_custom.page_size(), PdfPageSize::Trade6x9);
        assert_eq!(from_custom.pdf_font_size, Some(15.0));

        let from_comma: PdfOutput = serde_json::from_str(
            r#"{"custom_size": "14,8x21,0", "unit": "centimeter", "pdf_page_margin_left": 24.0}"#,
        )
        .unwrap();
        assert!((from_comma.pdf_page_width.unwrap() - 419.53).abs() < 0.2);
        assert!((from_comma.pdf_page_height.unwrap() - 595.28).abs() < 0.2);
        assert_eq!(from_comma.pdf_margin_left, Some(24.0));
        assert_eq!(from_comma.pdf_margin_right, Some(72.0));
        assert_eq!(from_comma.pdf_margin_top, Some(72.0));
        assert_eq!(from_comma.pdf_margin_bottom, Some(72.0));

        let from_other: PdfOutput = serde_json::from_str(
            r#"{"pdf_page_width": 500.0, "pdf_page_height": 700.0, "pdf_margin": 40.0, "pdf_font_size": 10.5}"#,
        )
        .unwrap();
        assert_eq!(from_other.page_size(), PdfPageSize::Custom);
        assert_eq!(from_other.pdf_margin, Some(40.0));
        assert_eq!(from_other.pdf_font_size, Some(10.5));
    }

    #[test]
    fn page_setup_fallback_per_side_margins_and_multiline_sr_regex_work() {
        if !crate::run_with_isolated_config(
            "conversion_preferences::tests::page_setup_fallback_per_side_margins_and_multiline_sr_regex_work",
            "BINDERY_CONV_PAGESETUP_CHILD",
        ) {
            return;
        }
        let conv = crate::preferences::config_dir().unwrap().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("pdf_output.py"),
            br#"json:{
                "paper_size": "a4",
                "pdf_page_margin_left": 0.0,
                "pdf_page_margin_right": 48.0,
                "pdf_page_margin_top": 0.0,
                "pdf_page_margin_bottom": 60.0,
                "pdf_default_font_size": 20.0,
                "pdf_page_numbers": true,
                "pdf_header_template": "<p>_SECTION_</p>"
            }"#,
        )
        .unwrap();
        fs::write(
            conv.join("page_setup.py"),
            br#"json:{"margin_left": 18.0, "margin_top": 24.0}"#,
        )
        .unwrap();
        fs::write(
            conv.join("search_and_replace.py"),
            br#"json:{"sr1_search": "^Chapter\\s+\\d+$", "sr1_replace": "Ch"}"#,
        )
        .unwrap();

        let opts = Defaults::load().unwrap().convert_options().unwrap();
        assert_eq!(opts.pdf_margin_left, Some(18.0));
        assert_eq!(opts.pdf_margin_right, Some(48.0));
        assert_eq!(opts.pdf_margin_top, Some(24.0));
        assert_eq!(opts.pdf_margin_bottom, Some(60.0));
        assert_eq!(opts.pdf_font_size, Some(15.0));
        assert!(opts.pdf_page_numbers);
        assert_eq!(
            opts.pdf_header_template.as_deref(),
            Some("<p>_SECTION_</p>")
        );
        assert_eq!(
            opts.search_replace,
            vec![(r"^Chapter\s+\d+$".into(), "Ch".into())]
        );
    }

    #[test]
    fn calibre_921_footer_template_indent_size_kepub_and_default_margins() {
        if !crate::run_with_isolated_config(
            "conversion_preferences::tests::calibre_921_footer_template_indent_size_kepub_and_default_margins",
            "BINDERY_CONV_921_CHILD",
        ) {
            return;
        }
        let conv = crate::preferences::config_dir().unwrap().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("look_and_feel.py"),
            br#"json:{"remove_paragraph_spacing": true, "remove_paragraph_spacing_indent_size": 2.25}"#,
        )
        .unwrap();
        fs::write(
            conv.join("pdf_output.py"),
            br#"json:{"pdf_header_template": "<p>_SECTION_</p>", "pdf_footer_template": "<p>_PAGENUM_/_TOTAL_PAGES_</p>"}"#,
        )
        .unwrap();
        fs::write(
            conv.join("kepub_output.py"),
            br#"json:{"kepub_prefer_justification": true}"#,
        )
        .unwrap();

        let opts = Defaults::load().unwrap().convert_options().unwrap();
        assert!(opts.remove_paragraph_spacing);
        assert_eq!(opts.remove_paragraph_spacing_indent_size, Some(2.25));
        assert_eq!(
            opts.pdf_header_template.as_deref(),
            Some("<p>_SECTION_</p>")
        );
        assert_eq!(
            opts.pdf_footer_template.as_deref(),
            Some("<p>_PAGENUM_/_TOTAL_PAGES_</p>")
        );
        assert!(opts.kepub_prefer_justification);
        // Unset margins/font stay None so bindery_formats applies Calibre's 72pt/15pt defaults.
        assert_eq!(opts.pdf_margin, None);
        assert_eq!(opts.pdf_font_size, None);

        // Validation uses Calibre's 72pt default margins (width=120 fails with 72+72 >= 120).
        let mut narrow = Defaults::default();
        narrow.pdf_output.pdf_page_width = Some(120.0);
        assert!(narrow.convert_options().is_err());
        narrow.pdf_output.pdf_margin = Some(0.0);
        assert!(narrow.convert_options().is_ok());
    }

    #[test]
    fn decode_recommendations_handles_bom_comments_py2_prefixes_and_multiline_triple_quotes() {
        // UTF-8 BOM + whitespace before json:
        let bom_json =
            decode_recommendations(b"\xef\xbb\xbf  \n json:{\"paper_size\": \"a4\"}").unwrap();
        assert_eq!(bom_json["paper_size"], "a4");
        assert!(
            decode_recommendations(b"\xef\xbb\xbf  \t\n")
                .unwrap()
                .is_empty()
        );

        // Legacy Python-2 dict with BOM, comments, u'/'r' prefixes, and multiline triple-quoted strings.
        let legacy = concat!(
            "\u{feff}# Legacy GuiRecommendations\n",
            "{\n",
            "  u'extra_css': u'''p {\n",
            "    margin: 0;\n",
            "  }''', # inline comment\n",
            "  r'sr1_search': r'^Chapter\\s+\\d+',\n",
            "  u'smarten_punctuation': True,\n",
            "  'filter_css': set([u'font-family', u'color']),\n",
            "}\n",
        );
        let decoded = decode_recommendations(legacy.as_bytes()).unwrap();
        assert_eq!(decoded["extra_css"], "p {\n    margin: 0;\n  }");
        assert_eq!(decoded["sr1_search"], r"^Chapter\s+\d+");
        assert_eq!(decoded["smarten_punctuation"], true);
        assert_eq!(
            decoded["filter_css"],
            serde_json::json!(["font-family", "color"])
        );
    }

    #[test]
    fn paper_sizes_unknown_unit_negative_margins_and_pipe_pickle_overlay() {
        assert_eq!(paper_size_points("ledger"), Some((1224.0, 792.0)));
        assert_eq!(paper_size_points("executive"), Some((540.0, 720.0)));
        assert_eq!(paper_size_points("tabloid"), Some((792.0, 1224.0)));
        assert_eq!(unit_to_points(Some("bogus")), 1.0);
        assert_eq!(unit_to_points(None), 72.0);

        let mut d = Defaults::default();
        // Negative margins clamp to 0.0; 0.0 margin falls back to 5.0 pt page_setup default.
        let payload = br#"json:{"smarten_punctuation":true,"pdf_page_margin_left":-10.0,"pdf_page_margin_right":0.0,"pdf_page_margin_top":20.0,"pdf_page_margin_bottom":30.0}"#;
        let mut pickled = vec![0x80, 0x02, b'T'];
        pickled.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        pickled.extend_from_slice(payload);
        pickled.push(b'.');
        d.apply_book_pipe_options(&pickled);
        let opts = d.convert_options_for("pdf").unwrap();
        assert!(opts.smarten_punctuation);
        assert_eq!(opts.pdf_margin_left, Some(0.0));
        assert_eq!(opts.pdf_margin_right, Some(5.0));
        assert_eq!(opts.pdf_margin_top, Some(20.0));
        assert_eq!(opts.pdf_margin_bottom, Some(30.0));
    }

    #[test]
    fn unwrap_pickle_bytes_guards_overflow_and_pipe_preserves_global_margins_and_page_setup() {
        if !crate::run_with_isolated_config(
            "conversion_preferences::tests::unwrap_pickle_bytes_guards_overflow_and_pipe_preserves_global_margins_and_page_setup",
            "BINDERY_CONV_PIPE_MERGE_CHILD",
        ) {
            return;
        }
        // 4. Malformed BINUNICODE8 / BINBYTES8 with u64::MAX length must not panic.
        for op in [0x8du8, 0x8eu8] {
            let mut bad = vec![0x80, 0x04, op];
            bad.extend_from_slice(&u64::MAX.to_le_bytes());
            bad.extend_from_slice(b"abc.");
            assert_eq!(unwrap_pickle_bytes(&bad), bad.as_slice());
        }

        // 5. Partial per-book PIPE margin override must preserve unset global sides and
        // resolve 0.0 against merged per-book + global page_setup.
        let conv = crate::preferences::config_dir().unwrap().join("conversion");
        fs::create_dir_all(&conv).unwrap();
        fs::write(
            conv.join("pdf_output.py"),
            br#"json:{
                "pdf_page_margin_left": 36.0,
                "pdf_page_margin_right": 40.0,
                "pdf_page_margin_top": 44.0,
                "pdf_page_margin_bottom": 48.0
            }"#,
        )
        .unwrap();
        fs::write(
            conv.join("page_setup.py"),
            br#"json:{"margin_left": 18.0, "margin_top": 24.0}"#,
        )
        .unwrap();

        let mut d = Defaults::load().unwrap();
        d.apply_book_pipe_options(
            br#"json:{"pdf_page_margin_left": 0.0, "pdf_page_margin_top": 0.0, "margin_top": 30.0}"#,
        );
        let opts = d.convert_options_for("pdf").unwrap();
        assert_eq!(opts.pdf_margin_left, Some(18.0));
        assert_eq!(opts.pdf_margin_right, Some(40.0));
        assert_eq!(opts.pdf_margin_top, Some(30.0));
        assert_eq!(opts.pdf_margin_bottom, Some(48.0));
    }
}
