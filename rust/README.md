# Calibre Rune

Calibre Rune is a standalone Rust desktop application for calibre libraries. Its Rune interface, catalogue, format conversion, metadata providers, content sharing and reader transports run locally. A library is the familiar folder containing `metadata.db`. Close other library managers before writing to the same folder. Use a copy of an existing library while evaluating this development release.

## Open the application

On macOS, open **Calibre Rune.app** from `rust/dist/Standalone/macOS`. Choose **Create library** for a new collection or **Open library** to select an existing folder. The app remembers the last library. Platform build and verification instructions are available for [Linux](LINUX.md) and [Windows](WINDOWS.md).

## Manage books

- **Add books** imports book files and embedded metadata and cover art. **Add format to this book** attaches another format to the selected record. **Save a copy** exports the selected file with current metadata and cover art for EPUB and KEPUB.
- **Edit metadata and cover** edits bibliographic fields and existing editable custom columns. Choose, generate, rotate or crop a cover. Review downloaded details before saving. Renaming a book preserves its UUID, attached files and extra book data.
- **Library tools** creates custom metadata columns, applies a field change to the current search results after review, restores removed books and shares the library. Use **Back up all book metadata** to regenerate the OPF files. The `calibredb check_library` command reports missing books, extra files and missing artwork. The local catalogue, OPF backups and original file formats can be opened by calibre.
- **Convert to file** saves a separate copy. Library tools can also convert a book and attach the new format to its record. Use `ebook-meta` for an external EPUB or KEPUB. Use `calibredb embed_metadata` to write current library fields and covers into attached EPUB and KEPUB files. The format report lists tested inputs, outputs, layout coverage and known differences. [Format support](formats/README.md)
- **Share library on local network** serves an OPDS catalogue and browser downloads. The desktop share is read-only and accessible to anyone on that network. The CLI also supports explicit loopback-only writes via calibre's JSON library endpoints.

## Connect a reader

Open **Devices** to discover USB readers, choose mounted storage, connect through MTP or start a wireless connection. Pair a compatible client on the same network. Wireless transfers, password negotiation, reconnection and discovery have independent protocol tests. The device matrix tracks default storage paths, transports, device databases and model-specific operations. Matching a model's USB ID establishes recognition. Actual hardware coverage is tracked separately. [Device compatibility](devices/README.md)

Use **Email to reader** to send the selected book and its current EPUB metadata to a configured recipient. Configure an address, relay and preferred formats through **Email settings** in Library tools. [Email delivery](mail/README.md)

## Look up books

The metadata editor searches the built-in Amazon and Google Books sources. **Bookstores** searches regional Kindle stores, Google Books and Barnes & Noble. Repeated work uses caches and providers' retry deadlines. The Barnes & Noble legacy listing endpoint returned HTTP 404 in the live check. The app also offers the current website search. [Provider behavior and live checks](providers/README.md)

## Build and verify

From the checkout root on macOS, build the app with Cargo and the macOS developer tools. Python runs the packaging script during development. The shipped executables and bundled resources are native.

```sh
python3 rust/package_macos.py
cargo run --locked --manifest-path rust/desktop/Cargo.toml -- --library "/path/to/Library"
cargo run --locked --manifest-path rust/app/Cargo.toml -- --list-tools
python3 rust/parity/standalone.py "rust/dist/Standalone/macOS/Calibre Rune.app/Contents/MacOS/calibre-cli"
```

The standalone test creates temporary libraries and runs with an empty executable search path. Pass `--reference /path/to/calibre-debug` to check the saved catalogue, OPF backup, custom columns and book UUIDs using a separate stock calibre 9.20 process.

The edition has fixed built-ins. Its scope excludes installable plugins, local reading and annotations, editing book contents, news/RSS, social features and AI. Full retained-feature parity remains open. [Port status](MAP.md)
