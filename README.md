# Bindery

Bindery is a native Rust desktop app for managing calibre libraries. It reads and writes existing libraries, edits and converts books, and transfers them to readers. It runs without Python, Qt or a separate calibre installation.

Close calibre before editing a shared library. Try a new build on a backup first.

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
- [Calibre compatibility tests](rust/parity/README.md)
- [Port Rules](rust/RULES.md)

## License

Licensed under [GPL-3.0-only](LICENSE). See [COPYRIGHT](COPYRIGHT) for attribution.
