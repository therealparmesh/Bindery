# Bindery

**Bindery** is a standalone native Rust desktop application for managing calibre ebook libraries. It runs entirely locally—with no Python, Qt, or external calibre installation required—while staying compatible with standard `metadata.db` library folders and OPF backups.

> **Tip:** Close other calibre library managers before writing to the same library folder. When testing a new build, try it on a copy of your library first.

---

## Quick Start

| Platform | How to run | Requirements |
| --- | --- | --- |
| **macOS (Apple Silicon)** | Open `rust/dist/Standalone/macOS/Bindery.app` | macOS system frameworks only |
| **Windows (x64)** | Extract `Bindery-Standalone-Windows-x64.zip` and launch `bindery.exe` | Standard Windows 10/11 system DLLs |
| **Linux (ARM64 / x86-64)** | Extract `bindery-standalone-linux-*.tar.gz` and run `./bindery` | X11 or Wayland session, GPU driver, D-Bus |

On first launch, choose **Open library** to pick an existing folder containing `metadata.db`, or **Create library** to start fresh. Bindery remembers your last opened library automatically.

---

## Features at a Glance

### Library & Search
- **Library management:** Switch between recent libraries, import books via file picker, recursive folder scan, drag-and-drop, or OS *Open With*, drag books straight out of Bindery as files, create **empty book records** (`+ Empty`), **merge duplicate book records** (`M`, combining formats, tags, identifiers, descriptions, and covers while moving merged sources to trash), **find duplicate books**, handle same-title import duplicates (respecting calibre's automerge preferences), attach/remove/restore formats (including **Restore all** & **Empty trash**), reveal a book's containing folder (`O`), copy formatted book metadata to the clipboard, and manage per-book supporting files in `data/`.
- **Fast search, Cover Grid, Tag Browser & Virtual Libraries:** Switch between customizable **List** columns (including custom columns) and a **Cover Grid** view, and drag dividers to resize the collapsible **Tag Browser**, catalogue, and **Book Details** panes. Filter by title, author, tag, series, publisher, format, rating, on-device status, custom columns, saved searches (save and apply directly from the search bar), and boolean expressions—or click any author, series, publisher, or tag in **Book details** to filter immediately. In the **Tag Browser**, live-filter categories, sort alphabetically or by count, switch All/Any match mode, and right-click items for quick actions.
- **Multi-select & bulk editing:** Select books with checkboxes, `Shift+Click` ranges, `Cmd/Ctrl+Click` toggles, or `Cmd/Ctrl+A` for batch **Bulk metadata edit** (Basic fields with per-field Clear & auto-sort, configurable Series Start/Step, Cover Generate/From-Ebook/Trim/Remove, Custom metadata tab, and Search & replace with custom columns, Destination field, and Replace/Prepend/Append modes), **Merge book records**, **Embed metadata**, **Copy/Move to library…**, bulk convert & attach, bulk save to disk, bulk **Send to device**, or bulk remove.
- **Native desktop integration & shortcuts:** Native OS menu bar (`File`, `Book`, `View`, `Tools`, `Help`), right-click context menus, interactive zoom/pan **Cover Preview**, Auto/Light/Dark theme toggle synced to native window chrome, unsaved-changes close guard, and `?` shortcuts dialog (`↑`/`↓`, double-click or `V` to View, `E` to Edit/Bulk Edit, `C` to Convert, `O` to Reveal folder, `M` to Merge, `Delete`/`Backspace` to Remove, `/` or `Cmd/Ctrl+F` to Search, `Cmd/Ctrl+S` to Save, `Esc` to dismiss).
- **Full-text search:** Locally indexes ebook body text and supports phrase queries, boolean operators, prefix matching, diacritic folding, and optional word stemming.
- **Custom columns & categories:** Create or delete custom metadata columns, globally rename or delete authors, series, tags, or publishers in **Manage categories**, and evaluate General Program Mode (GPM) templates, stored template functions, and database functions (`book_count`, `book_values`, `field_exists`).
- **Maintenance & catalogues:** Verify library files on disk, find duplicates, back up all book OPFs, rebuild damaged `metadata.db` files from OPF backups, clone library settings to a new folder, copy or move books to another library, embed updated library metadata & covers directly into stored book files, and generate catalogues in CSV, XML, BibTeX, EPUB, AZW3, or MOBI.

### Metadata, Covers & Repair
- **Metadata & cover editor:** Edit bibliographic fields (including title sort, author sort with auto-compute, publication date helpers, and swap title/author) and custom columns with **live autocomplete & existing-value pickers** (selecting a series auto-fills the next series number), a **Manage tags** picker with library counts, an interactive **star rating picker**, **Read metadata / Extract cover from book format**, side-by-side downloaded metadata diff toggles, and **Previous / Next** book stepping. Replace (file picker, drag-and-drop, or **Paste cover** from clipboard), **Copy cover**, generate, rotate left/right, auto-trim borders, crop, save, or remove cover artwork with pixel dimensions readout. Renaming a book preserves its UUID, formats, and data files.
- **Online metadata & covers:** Look up editions and covers from Amazon, Google Books, Open Library, Edelweiss, direct Barnes & Noble URLs, and **Kindle high-resolution covers** (with multi-edition selection and rate-limit caching).
- **Ebook Metadata Repair:** Preview and apply edition-verified bibliographic updates and cover replacements across the selected book, checked books, or matching search results in **Merge** or **Wipe & rebuild** mode without modifying your original ebook files.

### Conversion, Viewing, Export & Preferences
- **Native conversion (`ebook-rs`):** Convert across 38 input formats and 27 output formats powered by [ebook-rs](https://github.com/SV-stark/ebook-rs), with smart punctuation, paragraph spacing removal, extra CSS, regex search & replace, and preferred input-format order. Every conversion leaves source library files untouched and re-embeds full Bindery library metadata, custom columns, and covers into writable outputs (while preserving unrelated keys in existing calibre JSON preference files on disk).
- **Focused Preferences hub (`Library tools → Preferences` or `Cmd/Ctrl+,`):** Configure the active settings—**Adding books** (auto-merge duplicates, merge mode, auto-convert before device send), **Conversion** (preferred input format order, smart punctuation, paragraph spacing, extra CSS), **Metadata download** (active providers, Amazon store region, append comments, max tags), and **Export & plugboards…** (save template, companion files, and saved plugboards)—persisted directly to calibre-compatible JSON files without disturbing unrelated keys.
- **View in default app:** Open the selected book format directly in your operating system's default reader application via native OS launch without touching library files.
- **Export & plugboards:** **Save to disk…** exports books with companion files using customizable filename templates; **Save a copy…** exports a single format with fresh embedded metadata and artwork; **Metadata plugboards** transform outgoing fields per format and destination.

### E-Readers & Purchased Books
- **Reader transports & driver settings:** Connect over **Wireless SmartDevice** (KOReader, XTEINK X4 Pro, and compatible apps—with optional Start at Launch, read-status sync, and automatic format refresh), **USB Mass Storage** (103 reader profiles including Kobo, KoboTouch, Kindle, and Sony PRS), **USB MTP** (Kindle Scribe/Paperwhite/Colorsoft, NOOK, Supernote), **Local folders**, and **XTEINK X4** Wi-Fi transfer. Edit accepted format priority, filename save templates, and subdirectory settings directly from any connected USB/Folder reader via **Driver settings**.
- **Purchased-book import:** Unlock and import locally stored books using your own exported keys or passwords (Kobo Desktop/device libraries, Adobe ADEPT & NOOK EPUB/PDF, PID-bound Kindle/Mobipocket, Kindle KFX-ZIP, legacy eReader PDB, and password-protected PDFs).

---

## Documentation Guides

| Guide | What it covers |
| --- | --- |
| [Format Support](formats/README.md) | 38 inputs, 27 outputs via `ebook-rs`, embedded metadata (17 extensions), and cover generation |
| [Reader & Device Compatibility](devices/README.md) | Wireless SmartDevice, USB Mass Storage, MTP, Kobo, Kindle, Sony PRS, and XTEINK support |
| [Metadata & Cover Providers](providers/README.md) | Amazon, Google Books, Open Library, Edelweiss, Barnes & Noble, Kindle hi-res covers, and caching |
| [Ebook Metadata Repair](repair/README.md) | Edition verification, Merge vs. Wipe & rebuild modes, artwork checks, and Google Books API key |
| [Purchased-Book Import](protected/README.md) | Supported formats, key/password inputs, and Kobo Desktop import workflow |
| [Port Rules](RULES.md) | Non-negotiable scope and parity invariants |

---

## Deliberate Scope Exclusions

Bindery focuses on a fast, reliable native library and device workflow. The following features are intentionally excluded:

- Built-in ebook viewer and annotations *(books open in your OS default reader app instead)*
- Ebook content editor and Polish Books
- Email-to-reader delivery
- Bookstores ("Get Books" store search and price comparison)
- PDF format conversion *(PDF remains fully supported for storage, metadata read/write, cover extraction, full-text search, View, device transfers, and purchased-book import)*
- News / RSS fetching, social features, AI features, and installable third-party plugins
- Content server (OPDS / web server) and public CLI tools (`calibredb`, `ebook-convert`, `calibre-server`)
- Python templates and legacy Sony LRF / Amazon Topaz formats

---

## Building & Packaging

Everything—including standalone packaging and license notice collection—is pure Rust (`rust/packager`).

### Run from source

```sh
cargo run --locked --manifest-path rust/desktop/Cargo.toml
```

### Package for macOS

Requires Rust and Xcode Command Line Tools:

```sh
cargo run --locked --manifest-path rust/packager/Cargo.toml -- macos
```

### Package for Linux (ARM64 or x86-64)

On a Debian/Ubuntu build host with Rust, C/C++ toolchain, `pkg-config`, and development headers for Wayland, X11/`xkbcommon`, `libudev`, and D-Bus:

```sh
# ARM64 (substitute x86_64-unknown-linux-gnu for x86-64)
cargo run --locked --manifest-path rust/packager/Cargo.toml -- linux --target aarch64-unknown-linux-gnu
```

Verify the resulting tarball in a clean container with a virtual display:

```sh
docker build --platform linux/arm64 -t bindery-linux-test - < rust/parity/linux-standalone.Dockerfile
docker run --rm --platform linux/arm64 \
  -v "$PWD/rust/dist/Standalone/Linux/bindery-standalone-linux-aarch64.tar.gz:/release.tar.gz:ro" \
  -v "$PWD/rust/parity/linux_standalone.sh:/check.sh:ro" \
  bindery-linux-test sh /check.sh /release.tar.gz
```

### Package for Windows (x64)

Cross-compile with MinGW-w64 (`x86_64-pc-windows-gnu`), or build natively on Windows with MSVC:

```sh
# Cross-compile from macOS / Linux
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows

# Native Windows (Visual Studio C++ build tools)
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows --target x86_64-pc-windows-msvc
```

---

## Testing

Run unit and integration tests across every crate with Cargo:

```sh
for crate in catalogue desktop devices formats packager protected providers repair; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml"
done
```
