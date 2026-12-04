//! Fixed metadata and bookstore providers for the standalone application.
mod cli;
mod edelweiss;
mod http;
mod kindle_covers;
pub use kindle_covers::{KINDLE_COVERS, KindleCover, KindleCovers};
mod identify;
pub use identify::ApplyPreferences;
mod identify_map;
mod listings;
#[cfg(feature = "identify-fixture")]
pub use identify::{Candidate, IdentifyPreferences, identify_editions};
mod metadata;
mod nook;
pub mod repair;

pub use cli::metadata_cli;
pub use http::Providers;
pub use listings::{Listing, listing_page, website_search};
pub use metadata::{BookMetadata, Lookup};

#[cfg(test)]
mod contracts;
