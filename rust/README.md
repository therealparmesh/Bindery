# Bindery

**Bindery** is a standalone native Rust desktop application for managing calibre ebook libraries—running locally with zero Python, Qt, or external calibre runtime dependencies while remaining compatible with standard `metadata.db` folders and OPF backups.

> **Tip:** Close other calibre library managers before writing to the same library folder, and try new builds on a copy of your library first.

---

## Features

### Library & Search
- **Library management:** Switch recent libraries, import via file picker, recursive folder scan, drag-and-drop, or OS *Open With*; drag books out as files; create empty records (`+ Empty`); merge records (`M`); find duplicates; attach/remove/restore formats and manage trash; reveal book folders (`O`); copy metadata to clipboard; and manage per-book `data/` attachments.
- **3-pane workspace:** Resizable **Tag Browser**, customizable **List / Cover Grid**, and **Book Details** with native OS menus, right-click context menus, zoomable Cover Preview, Auto/Light/Dark themes, unsaved-changes close guard, and `?` keyboard shortcuts.
- **Search, virtual libraries & full-text search:** Filter by standard fields, custom columns, saved searches, virtual libraries, boolean expressions, and on-device status; index and search full ebook body text (phrases, prefix, diacritic folding, optional stemming).
- **Cross-format annotations:** Create, edit, and soft-delete highlights, underlines, bookmarks, and notes stored in calibre's native `annotations` tables with FTS5 search (exact and stemmed), import from PDFs, Kindle `My Clippings.txt` and mounted `.mbp` or `.pdr` files, KOReader `.sdr/*.lua` sidecars, Kobo `KoboReader.sqlite`, and Calibre JSON, and export as Markdown, W3C Web Annotation JSON-LD, or Calibre JSON.
- **Bulk editing & maintenance:** Multi-select bulk edit (basic fields, series autonumbering, cover actions, custom columns, regex search & replace), custom column CRUD, category rename/delete, GPM templates & stored functions, library integrity check, OPF backup & `metadata.db` recovery, library clone/copy/move, embed metadata, and CSV/XML/BibTeX/EPUB/AZW3/MOBI catalogues.

### Metadata, Covers & Repair
- **Metadata & cover editor:** Edit bibliographic fields and custom columns with live autocomplete, existing-value pickers, Manage Tags, star rating picker, extract metadata/cover from format, side-by-side download diff toggles, Previous/Next stepping, and full cover editing (replace, paste/copy, generate, rotate, auto-trim, crop, save, remove).
- **Online lookups & Ebook Metadata Repair:** Query Amazon (15 regions), Google Books, Open Library, Edelweiss, Barnes & Noble direct URLs, and Kindle hi-res covers; preview and apply edition-verified Merge or Wipe & rebuild repairs without touching original ebook files.

### Conversion, Export & Preferences
- **Conversion (`ebook-rs`):** Convert across 42 input formats and 29 output formats (including PDF input and output) powered by [ebook-rs](https://github.com/SV-stark/ebook-rs), with smart punctuation, paragraph spacing removal, extra CSS, regex search & replace, preferred output format, and preferred input-format order. Conversions leave source files untouched and re-embed full Bindery library metadata, custom columns, and covers into writable outputs.
- **Preferences & Calibre migration (`Library tools → Preferences` or `Cmd/Ctrl+,`):** Configure Adding books (duplicate automerge, auto-convert before send), Conversion (preferred output format, preferred input order, smart punctuation, paragraph spacing, extra CSS), Metadata download (providers, Amazon region, append comments, max tags), and Export & plugboards—persisted to calibre-compatible JSON files while preserving unrelated keys. Import existing calibre preferences non-destructively (including legacy `tweaks.py` and Python-literal conversion configs) and open existing calibre libraries directly with automatic schema migration.
- **View & export:** Open books in the OS default reader app without touching library files; export via **Save to disk…**, **Save a copy…**, and **Metadata plugboards**.

### E-Readers & Purchased Books
- **Reader transports:** **Wireless SmartDevice** (KOReader, XTEINK X4 Pro, start-at-launch, read-status sync, format refresh), **USB Mass Storage** (103 reader profiles including Kobo/KoboTouch, Kindle, Sony PRS), **USB MTP** (Kindle, NOOK, Supernote), **Local folders**, and **XTEINK X4** Wi-Fi transfer, with editable per-driver format priority and save templates.
- **Purchased-book import:** Unlock and import locally stored books using your own exported keys or passwords.

---

## Recovering an interrupted Save to disk export

Bindery saves each book and its companion files together. A failed replacement restores the previous files. If the app stops during replacement, save to the same destination folder again with the same Bindery profile. Bindery will try to restore that folder before writing the next book. Leave the hidden staging folder in place until recovery finishes. If a file has changed since the interruption, move the edited file aside and retry. Other books already saved in the batch stay in place.

## Sharing a library with calibre

- A copy gets a new book UUID. A move keeps the existing UUID and sends the source to trash after the destination book is saved. Both operations copy supplementary files and per-book conversion settings. Matching custom columns must already exist in the destination.
- When merging books, check the destination for a `merge conflict` subfolder beside any file with a duplicate name. The original stays in place and the incoming file goes into that subfolder.
- Back up the entire library, including `metadata.db`. The `metadata.opf` files preserve category links but omit per-book conversion settings. calibre 9.19 and 9.20 skip hyphenated extensions such as `.kfx-zip` when rebuilding a database from the book folders. Bindery recognizes KFX-ZIP during recovery.
- For an HTML archive that calibre can identify by title and author, choose HTMLZ. Plain ZIP output contains HTML and its resources, which calibre’s ZIP metadata reader can report as “No ebook found”.

---

## Documentation Guides

| Guide | What it covers |
| --- | --- |
| [Format Support](formats/README.md) | 42 inputs, 29 outputs (including PDF) via `ebook-rs`, embedded metadata (18 extensions), and cover generation |
| [Calibre backwards compatibility](parity/README.md) | Release checks for library migration, OPF recovery, templates and device metadata |
| [Reader & Device Compatibility](devices/README.md) | Wireless SmartDevice, USB Mass Storage, MTP, Kobo, Kindle, Sony PRS, and XTEINK support |
| [Metadata & Cover Providers](providers/README.md) | Amazon, Google Books, Open Library, Edelweiss, Barnes & Noble, Kindle hi-res covers, and caching |
| [Ebook Metadata Repair](repair/README.md) | Edition verification, Merge vs. Wipe & rebuild modes, artwork checks, and Google Books API key |
| [Purchased-Book Import](protected/README.md) | Supported formats, key/password inputs, and Kobo Desktop import workflow |
| [Port Rules](RULES.md) | Non-negotiable scope and parity invariants |

---

## Scope Exclusions

- Built-in ebook viewer *(books open in the OS default reader app; cross-format annotations are natively supported)*
- Ebook content editor, Polish Books, email-to-reader delivery, and Bookstores ("Get Books")
- News/RSS fetching, social/AI features, third-party plugins, Content server, public CLI tools, Python templates, and legacy Sony LRF / Amazon Topaz formats

---

## Building, Packaging & Testing

Everything—including standalone packaging and license notice collection—is pure Rust (`rust/packager`).

```sh
# Run from source
cargo run --locked --manifest-path rust/desktop/Cargo.toml

# Package standalone builds
cargo run --locked --manifest-path rust/packager/Cargo.toml -- macos
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows
cargo run --locked --manifest-path rust/packager/Cargo.toml -- linux --target aarch64-unknown-linux-gnu

# Run all crate tests
for crate in catalogue desktop devices formats packager protected providers repair; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml"
done
```

Verify a Linux standalone tarball in a clean container with a virtual display:

```sh
docker build --platform linux/arm64 -t bindery-linux-test - < rust/parity/linux-standalone.Dockerfile
docker run --rm --platform linux/arm64 \
  -v "$PWD/rust/dist/Standalone/Linux/bindery-standalone-linux-aarch64.tar.gz:/release.tar.gz:ro" \
  -v "$PWD/rust/parity/linux_standalone.sh:/check.sh:ro" \
  bindery-linux-test sh /check.sh /release.tar.gz
```
