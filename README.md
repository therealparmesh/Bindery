# Bindery

Bindery is a native Rust ebook library manager compatible with [Calibre](https://github.com/kovidgoyal/calibre) libraries on macOS, Linux, and Windows. It manages libraries, edits metadata, converts formats, repairs bibliographic data, and transfers books to e-readers—without Python, Qt, or a Calibre installation.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/library-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/library.png">
  <img alt="Bindery library view showing books, metadata details, formats, and export actions" src="docs/screenshots/library.png">
</picture>

> **Back up your library before opening it in Bindery.** Legacy Calibre databases may be upgraded in place. Close Calibre before editing a shared library. OPF backups alone cannot restore saved searches or per-book conversion settings.

## Quick Start

```sh
cargo run --locked --manifest-path rust/desktop/Cargo.toml
```

## Capabilities and Scope

- **Included:** Calibre-compatible SQLite libraries, metadata and cover editing, bulk editing, full-text search, format conversion (47 input / 29 output formats), PDF support, annotation import, online metadata/cover downloads, edition-verified metadata repair, Calibre template expressions, and USB/MTP/wireless/folder reader transfers.
- **Opening books:** Use **Open** to launch a book in your system's default reader.
- **Out of scope:** Built-in ebook viewer, ebook editor, content server, CLI, news recipes, bookstore search, email delivery, social/AI features, Python templates, third-party plugins, Sony LRF, and Amazon Topaz.

## Library and Export Safety

- **Copy vs. move:** Copying assigns a new UUID. Moving preserves the UUID and sends the original to the trash after saving to the destination. Create matching custom columns in the destination library first.
- **Merging keeps the target’s existing formats.** Review different editions before removing duplicates. When supplementary files share a name, look for a `merge conflict` folder beside the original file.
- **Interrupted exports:** If an export stops mid-run, leave the hidden staging folder intact and retry with the same profile and destination. Bindery restores the interrupted book and keeps completed ones; if it detects a later edit, move that file aside and retry.
- **HTML archives and KFX-ZIP:** Choose HTMLZ when Calibre needs to read title and author from an HTML archive. Calibre 9.20.0 can skip hyphenated extensions such as `.kfx-zip` during database rebuilds.

## Documentation

- [Format support and conversion](rust/formats/README.md)
- [Readers and device transfers](rust/devices/README.md)
- [Metadata and cover sources](rust/providers/README.md)
- [Ebook metadata repair](rust/repair/README.md)
- [Purchased-book import](rust/protected/README.md)
- [Calibre compatibility tests](rust/parity/README.md)
- [Security policy](SECURITY.md)

## Build, Test, and Package

Run the native test suites from the repository root (see [Calibre compatibility tests](rust/parity/README.md) for the additional checks against stock Calibre):

```sh
for crate in catalogue desktop devices formats packager protected providers repair; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml" || exit 1
done
```

On macOS or Windows, also test the platform mount helper (`rust/devices/src/mounts/mac/Cargo.toml` or `rust/devices/src/mounts/win32/Cargo.toml`).

Build standalone platform packages (written to `rust/dist/Standalone` by default; see [`.github/workflows/release.yml`](.github/workflows/release.yml) for target selection, signing, and Linux checks):

```sh
cargo run --locked --manifest-path rust/packager/Cargo.toml -- macos
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows
cargo run --locked --manifest-path rust/packager/Cargo.toml -- linux --target x86_64-unknown-linux-gnu
```

Build macOS packages from the repository root so Cargo reads the [deployment target](.cargo/config.toml). The defaults are macOS 10.14.4 for Intel and 11.0 for Apple Silicon.

## License

Licensed under [GPL-3.0-only](LICENSE). New libraries use [Calibre 9.20.0's SQLite schema](rust/catalogue/assets/metadata_sqlite.sql) so both applications can open the same library. See [COPYRIGHT](COPYRIGHT) for Bindery and upstream credits.
