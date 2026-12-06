//! Fixed metadata and cover providers for the standalone application.
mod edelweiss;
mod http;
mod kindle_covers;
pub use kindle_covers::{KINDLE_COVERS, KindleCover, KindleCovers};
mod identify;
pub use identify::ApplyPreferences;
mod identify_map;
mod listings;
mod metadata;
mod nook;
pub mod preferences;
pub mod repair;

pub use http::Providers;
pub use metadata::{BookMetadata, Lookup};

#[cfg(test)]
mod contracts;
