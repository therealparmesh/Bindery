//! Fixed metadata and bookstore providers for the standalone application.
mod cli;
mod edelweiss;
mod http;
mod listings;
mod metadata;
mod nook;

pub use cli::metadata_cli;
pub use http::Providers;
pub use listings::{Listing, listing_page, website_search};
pub use metadata::{BookMetadata, Lookup};

#[cfg(test)]
mod contracts;
