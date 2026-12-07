# Bindery

A standalone, 100% native Rust desktop application for managing calibre ebook libraries — built with [Rune](https://github.com/anomalyco/rune) and `rune-kit`, with zero Python, Qt, or external calibre runtime dependencies.

- **Library-compatible:** Reads and writes standard calibre `metadata.db` folders, OPF backups, virtual libraries, custom columns, saved searches, and GPM templates.
- **Complete native desktop workflow:** Resizable 3-pane workspace (Tag Browser, Cover Grid / List with customizable columns, Book Details), native OS menu bar, drag-and-drop import & drag-out export, interactive zoomable cover preview, live metadata autocomplete & pickers, clipboard metadata/cover actions, multi-select bulk editing (with regex search & replace), merge records, find duplicates, embed metadata, copy/move to library, full-text search, cross-format annotations (CRUD, FTS5 search, PDF/Kindle/KOReader/Kobo import, Markdown/W3C/Calibre JSON export), native conversion (42 inputs, 29 outputs including PDF via `ebook-rs`, preserving full library metadata), online metadata/cover lookups, Ebook Metadata Repair, purchased-book import, and reader transports (Wireless SmartDevice, USB Mass Storage, USB MTP, Kobo, Kindle, Sony PRS, XTEINK).

## Quick Start

```sh
# Run the desktop application from source
cargo run --locked --manifest-path rust/desktop/Cargo.toml

# Run all crate tests
for crate in catalogue desktop devices formats packager protected providers repair; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml"
done
```

## Documentation

- [Full User & Build Guide](rust/README.md) — features, scope exclusions, building, and packaging for macOS, Linux, and Windows
- [Format Support & Conversion](rust/formats/README.md)
- [Reader & Device Compatibility](rust/devices/README.md)
- [Metadata & Cover Providers](rust/providers/README.md)
- [Ebook Metadata Repair](rust/repair/README.md)
- [Purchased-Book Import](rust/protected/README.md)
- [Port Rules](rust/RULES.md)

## License

Licensed under [GPL-3.0-only](LICENSE). See [COPYRIGHT](COPYRIGHT) for attribution.
