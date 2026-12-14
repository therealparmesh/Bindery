# Bindery

Bindery is a Rust adaptation of [Calibre](https://github.com/kovidgoyal/calibre) for macOS, Linux and Windows. It manages existing Calibre libraries, edits metadata, converts books and transfers them to readers. It runs without Python, Qt or a separate Calibre installation.

**Back up the whole library before opening it in Bindery.** Older databases may be upgraded in place. Close Calibre before editing a shared library. OPF backups alone cannot restore saved searches or per-book conversion settings.

## Run from source

```sh
cargo run --locked --manifest-path rust/desktop/Cargo.toml
```

Use **View** to open a book in your default reader. Bindery supports PDF, annotations, metadata downloads and Calibre template expressions. It does not run Python templates or third-party plugins. The built-in viewer, ebook editor, content server, CLI, news, bookstore search, email delivery, social and AI features, LRF and Topaz are outside its scope.

## Library and export safety

- Copying a book gives it a new UUID. Moving it preserves the UUID and sends the original to the trash after the destination is saved. Create matching custom columns in the destination first.
- After merging books, check the destination’s `merge conflict` folder for files with duplicate names.
- If **Save to disk** stops mid-export, leave the hidden staging folder intact. Retry with the same Bindery profile and destination. Bindery attempts to restore the interrupted book and keeps earlier completed books. If it detects a later edit, move that file aside and retry.
- Choose HTMLZ when Calibre needs to read title and author from an HTML archive. Calibre 9.19 and 9.20 can skip hyphenated extensions such as `.kfx-zip` during database rebuilds.

## Guides

- [Formats and conversion](rust/formats/README.md)
- [Readers and transfers](rust/devices/README.md)
- [Metadata and cover sources](rust/providers/README.md)
- [Metadata repair](rust/repair/README.md)
- [Purchased-book import](rust/protected/README.md)
- [Calibre compatibility tests](rust/parity/README.md)

## Test and package

Run the native tests from the repository root. The compatibility guide covers the additional checks against Calibre.

```sh
for crate in catalogue desktop devices formats packager protected providers repair; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml" || exit 1
done
```

Run the command for your platform. The packager writes to `rust/dist/Standalone` by default. See the [release workflow](.github/workflows/release.yml) for target selection, signing and Linux package checks.

```sh
cargo run --locked --manifest-path rust/packager/Cargo.toml -- macos
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows
cargo run --locked --manifest-path rust/packager/Cargo.toml -- linux --target x86_64-unknown-linux-gnu
```

## License

Bindery is distributed under [GPL-3.0-only](LICENSE). New libraries use
[Calibre 9.20.0’s SQLite schema](rust/catalogue/assets/metadata_sqlite.sql)
so both applications can open the same library. See [COPYRIGHT](COPYRIGHT)
for Bindery and upstream credits.
