//! Shared calibre EPUB output preferences used by desktop conversions.
use crate::{
    Result,
    kepub_preferences::{load_output, save_output},
};
use bindery_formats::{EpubOptions, EpubVersion, FlowOptions};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    pub epub_flatten: bool,
    pub epub_inline_toc: bool,
    pub epub_toc_at_end: bool,
    pub epub_version: String,
    pub epub_max_image_size: String,
    pub flow_size: usize,
    pub dont_split_on_page_breaks: bool,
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
        })
    }
    pub fn flow(&self) -> FlowOptions {
        FlowOptions {
            size_kb: self.flow_size,
            dont_split_on_page_breaks: self.dont_split_on_page_breaks,
        }
    }
}
