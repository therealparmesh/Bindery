//! Shared calibre EPUB output preferences used by desktop conversions.
use crate::{
    Result,
    kepub_preferences::{load_output, save_output},
};
use bindery_formats::{EpubOptions, EpubVersion, FlowOptions};
use serde::{Deserialize, Deserializer, Serialize};

fn null_as_false<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(false))
}
fn null_as_epub_version<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "2".into()))
}
fn null_as_none_str<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(|| "none".into()))
}
fn null_as_epub_flow<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<usize, D::Error> {
    Ok(Option::<usize>::deserialize(d)?.unwrap_or(FlowOptions::EPUB.size_kb))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    #[serde(deserialize_with = "null_as_false")]
    pub epub_flatten: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub epub_inline_toc: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub epub_toc_at_end: bool,
    #[serde(deserialize_with = "null_as_epub_version")]
    pub epub_version: String,
    #[serde(deserialize_with = "null_as_none_str")]
    pub epub_max_image_size: String,
    #[serde(deserialize_with = "null_as_epub_flow")]
    pub flow_size: usize,
    #[serde(deserialize_with = "null_as_false")]
    pub dont_split_on_page_breaks: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub no_default_epub_cover: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub no_svg_cover: bool,
    #[serde(deserialize_with = "null_as_false")]
    pub preserve_cover_aspect_ratio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toc_title: Option<String>,
}
impl Default for Defaults {
    fn default() -> Self {
        Self {
            epub_flatten: false,
            epub_inline_toc: false,
            epub_toc_at_end: false,
            epub_version: "2".into(),
            epub_max_image_size: "none".into(),
            flow_size: FlowOptions::EPUB.size_kb,
            dont_split_on_page_breaks: false,
            no_default_epub_cover: false,
            no_svg_cover: false,
            preserve_cover_aspect_ratio: false,
            toc_title: None,
        }
    }
}
impl Defaults {
    pub fn load() -> Result<Self> {
        load_output("epub_output")
    }
    pub fn save(&self) -> Result<()> {
        self.options()?;
        save_output("epub_output", self)
    }
    pub fn options(&self) -> Result<EpubOptions> {
        let version = match self.epub_version.as_str() {
            "2" => EpubVersion::Two,
            "3" => EpubVersion::Three,
            _ => return Err("Choose EPUB version 2 or 3".into()),
        };
        Ok(EpubOptions {
            flatten: self.epub_flatten,
            inline_toc: self.epub_inline_toc,
            toc_at_end: self.epub_toc_at_end,
            version,
            max_image_size: self.epub_max_image_size.parse()?,
            no_default_epub_cover: self.no_default_epub_cover,
            no_svg_cover: self.no_svg_cover,
            preserve_cover_aspect_ratio: self.preserve_cover_aspect_ratio,
            toc_title: self.toc_title.clone(),
        })
    }
    pub fn flow(&self) -> FlowOptions {
        FlowOptions {
            size_kb: self.flow_size,
            dont_split_on_page_breaks: self.dont_split_on_page_breaks,
        }
    }
}
