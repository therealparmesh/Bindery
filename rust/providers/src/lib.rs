//! Fixed metadata and cover providers for the standalone application.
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

#[cfg(test)]
mod contracts;
