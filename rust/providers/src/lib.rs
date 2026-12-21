//! Fixed metadata and cover providers for the standalone application.
#![forbid(unsafe_code)]
mod edelweiss;
mod http;
mod kindle_covers;
pub use kindle_covers::{KINDLE_COVERS, KindleCover};
mod identify;
pub use identify::ApplyPreferences;
#[path = "../../shared/config.rs"]
mod config;
mod identify_map;
mod listings;
mod metadata;
mod nook;
pub mod preferences;
pub mod repair;
#[path = "../../shared/state.rs"]
mod state;

pub use http::Providers;
pub use metadata::{BookMetadata, Lookup};

pub(crate) fn canonical_language(s: &str, split_on: &[char]) -> Option<&'static str> {
    let trimmed = s.trim();
    let code = trimmed
        .split(split_on)
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    isolang::Language::from_639_1(&code)
        .or_else(|| isolang::Language::from_639_3(&code))
        .or_else(|| isolang::Language::from_name_lowercase(&trimmed.to_ascii_lowercase()))
        .map(|l| l.to_639_3())
}

#[cfg(test)]
mod contracts;
