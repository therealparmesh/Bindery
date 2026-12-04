# Calibre Rune

Calibre Rune is a Rust desktop application for existing calibre libraries. It uses the native Rune interface from the OpenCode Rune project and the calibre 9.20.0 file formats and device protocols.

## Open a library

On macOS, open **Calibre Rune.app** from `rust/dist`. Select the folder containing `metadata.db` if your library does not open automatically. The application remembers the last library you selected. Choose **Create library** on the opening screen to start with an empty folder.

Select a book and choose **Edit metadata and cover** to edit its title, authors, series, series number, tags, publisher, identifiers, languages, rating and comments. Choose an image, crop or rotate the cover, generate one, or preview downloaded metadata and artwork. **Save changes** writes the draft. **Cancel** discards it. The **Library tools** window provides bulk edits, custom columns and the remaining calibre library operations. Calibre grants one process write access at a time. While the device manager owns the library, you can edit metadata in that window. Close it to resume writing from Rune.

## Connect a reader

Choose **Devices → Wireless device connection** to start the calibre wireless listener and select its password and port. Pair the reader's calibre-compatible client. Choose **Open device manager** for transfers, storage cards, model-specific settings and ejection. **Connect folder** opens a folder through calibre's built-in folder driver. The Content server offers OPDS and book downloads for clients that use those services. [Device compatibility and protocol checks](devices/README.md)

## Look up a book

The metadata editor offers Amazon and Google Books lookup by identifiers, title and authors. **Bookstores** searches a selected regional Kindle store, Google Books or Barnes & Noble. Google offer details load on demand. Barnes & Noble's inherited listing route returned HTTP 404 during verification. The application offers its current website search when the listing route fails. Retailers control quotas and availability. [Provider requests, throttling and test evidence](providers/README.md)

## Build

The macOS packager takes an original calibre **9.20.0** application bundle, a Rust toolchain and Python 3. From the checkout root, run the following command using the path to the original app.

```sh
python3 rust/package_macos.py /path/to/calibre.app
```

The resulting locally signed application includes the Rune executable, native Rust helpers, the matching compatibility runtime and the edition's source changes. The packaged app can run without another calibre installation. To run the desktop from the checkout, set the executable directory and the source directory:

```sh
export CALIBRE_BIN_DIR=/path/to/calibre/binaries
export CALIBRE_DEVELOP_FROM="$PWD/src"
cargo run --locked --manifest-path rust/desktop/Cargo.toml -- --library "/path/to/library"
```

The Linux packager takes an unpacked calibre 9.20.0 distribution for the target architecture. Windows x64 builds use the matching installed runtime. [Linux instructions](LINUX.md) · [Windows instructions](WINDOWS.md)

## Migration status

The catalogue, Rune desktop, cover transformations, PalmDOC compression, a Textile conversion step, and Linux USB descriptor scanning have Rust implementations. Most book conversion, database writes, retailer integrations, USB/MTP drivers and wireless sync still use bundled calibre code. The edition uses fixed built-ins. Third-party extension loading and installation, AI, social actions, ebook content editing, local reading, annotations and news/RSS are outside its product scope. The underlying compatibility runtime still contains upstream implementation files.

The project records Rust Anything comparisons against the original and exercises actual library, converter, provider and wireless paths. Hardware-independent protocol checks cover discovery, authentication, transfer, synchronization and reconnection. Individual USB and wireless reader models still require physical testing. [Migration map and replay instructions](MAP.md)
