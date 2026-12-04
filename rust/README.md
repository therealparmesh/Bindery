# Calibre Rune

Calibre Rune is a standalone Rust desktop application for calibre libraries. Its Rune interface, catalogue, format conversion, metadata providers, content sharing and reader transports run locally. A library is the familiar folder containing `metadata.db`. Close other library managers before writing to the same folder. Use a copy of an existing library while evaluating this development release.

## Open the application

On macOS, open **Calibre Rune.app** from `rust/dist/Standalone/macOS`. Choose **Create library** for a new collection or **Open library** to select an existing folder. The app remembers the last library. Platform build and verification instructions are available for [Linux](LINUX.md) and [Windows](WINDOWS.md).

## Manage books

- **Add books** imports book files and embedded metadata and cover art. For matching titles, choose a specific edition, skip the file or create a new record. Manual replacement sends the previous format to Library tools for recovery. If you enabled automatic merging in calibre, Rune follows its overwrite, keep or new-record preference. **Add format to this book** attaches another format to the selected record. Choose **Manage data files** to add, save, rename or remove supporting files, including files in subfolders. Library exports include these files by default. Use `calibredb export --dont-save-extra-files` to omit them. **Save a copy** exports the selected file with current metadata and cover art in supported formats, including EPUB, KEPUB and unencrypted Kindle books.
- **Edit metadata and cover** edits bibliographic fields and existing editable custom columns. Choose, generate, rotate or crop a cover. Under **Download metadata**, choose **Configured sources** or a retailer. Select an edition, review its details and cover, then save. Renaming a book preserves its UUID, attached files and extra book data.
- **Save to disk…** exports the selected book's formats, metadata file, cover and attachments to a folder. **Save a copy…** saves just the selected format. Open **Library tools → Export settings** to change the filename template, date format, formats, and companion files. Under **Metadata plugboards**, choose a format and destination, then add source templates and the fields they set on the outgoing book. For example, use `{series} {series_index} - {title}` as the template, `title` as the field, and `save_to_disk` or `SMART_DEVICE_APP` as the destination. The command-line export accepts the same filename template for local and shared libraries.
- **Library tools** creates custom metadata columns, applies a field change to the current search results after review, restores removed books and individual formats, manages saved searches and shares the library. **Back up all book metadata** writes book OPFs and library preferences. **Recover a library from backups** rebuilds a damaged catalogue and retains a copy of the previous database. **Copy settings to a new library** copies custom column definitions, saved searches and other preferences into an empty library. The `calibredb check_library` command reports missing books, extra files and missing artwork. The local catalogue, OPF backups and original file formats can be opened by calibre.
- **Convert to file** saves a separate copy. Choose **Convert and add a format** to attach a converted book to its record. **Kobo conversion settings** controls justification, hyphenation, image size, chapter size and page breaks for KEPUB output. Rune shares these defaults with calibre. Use `ebook-meta` for a file or `calibredb embed_metadata` for attached files. Both support EPUB, KEPUB, HTMLZ, TXTZ, DOCX and unencrypted Kindle MOBI, AZW, AZW3, PRC and POBI. Supported fields follow the file format. Word files store a designated package thumbnail. The format report lists tested inputs, outputs, layout coverage and known differences. [Format support](formats/README.md)
- **Share library on local network** serves an OPDS catalogue and browser downloads. The desktop share is read-only and accessible to anyone on that network. The command-line server also supports multiple libraries, authenticated accounts, HTTPS and remote calibre clients. [Configure server access](SERVER.md)

## Connect a reader

Open **Devices** to discover USB readers, choose mounted storage, connect through MTP or start a wireless connection. Rune associates mounted reader volumes with their USB devices on macOS, Linux and Windows. Pair a compatible wireless client on the same network. Readers can synchronize their read flag and last-read date into library columns and request updated copies of books they already hold. Wireless transfers, password negotiation, reconnection and discovery have independent protocol tests. A released KOReader client also transferred books both ways and kept its updated metadata across a restart. The device matrix tracks default storage paths, transports, device databases and model-specific operations. Matching a model's USB ID establishes recognition. Actual hardware coverage is tracked separately. [Device compatibility](devices/README.md)

Use **Email to reader** to send the selected book and its current EPUB metadata to a configured recipient. Configure an address, relay and preferred formats through **Email settings** in Library tools. [Email delivery](mail/README.md)

**Wireless** in Devices has a shared **Start wireless connection at launch** setting. This is the connection used by XTEINK X4 Pro, KOReader and other calibre wireless clients. The original XTEINK X4 has separate PC Transfer controls.

## Purchased books and edition repair

**Import purchased books** lists a downloaded Kobo library or imports selected files using an exported key or password. Supported files include Adobe and NOOK EPUBs, PID-bound Mobipocket and KF8 books, and standard password-protected PDFs. [Import formats and verification](protected/README.md)

**Library tools → Repair ebook metadata** previews edition-verified changes before updating selected or matching books. You can merge verified fields or choose the wipe-and-rebuild mode. The original book files stay intact. The repair screen can also save, replace or clear an optional Google Books API key. **Download Kindle covers** in the metadata editor lets you choose among high-resolution edition covers. [Original personal tools](https://github.com/therealparmesh/calibre-plugins) · [Kindle hi-res covers](https://github.com/lbschenkel/calibre-amazon-hires-covers)

## Look up books

The metadata editor searches the built-in Amazon and Google Books sources. **Bookstores** searches regional Kindle stores, Google Books and Barnes & Noble. Repeated work uses caches and providers' retry deadlines. Barnes & Noble retired the listing URL used by calibre. The port can search the public NOOK collection or read a selected product URL. Full catalogue search opens on the retailer’s site. [Provider behavior and live checks](providers/README.md)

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
