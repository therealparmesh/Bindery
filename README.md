<div align="center">

<img src="rust/desktop/assets/icon.png" width="96" height="96" alt="">

# Bindery

**A native Rust ebook library manager — drop-in compatible with Calibre libraries.**

*Pure Rust · Native [Rune](https://github.com/anomalyco/rune) UI · macOS, Linux & Windows · Zero Python, Qt, or DRM-removal code*

[Quick Start](#quick-start) · [Features](#features) · [Crate Docs](#architecture-and-documentation) · [Build & Package](#build-test-and-package) · [Uninstall](#uninstalling-cleanly) · [Security](SECURITY.md)

</div>

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/library-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/screenshots/library.png">
  <img alt="Bindery library view showing books, metadata details, formats, and export actions" src="docs/screenshots/library.png">
</picture>

> [!IMPORTANT]
> **Back up your library before opening it in Bindery.** Legacy Calibre databases (schema 1–27) are upgraded in place to schema 28 (Calibre 9.21.0). Close Calibre before editing a shared library. OPF backups alone cannot restore saved searches or per-book conversion settings.

---

## Why Bindery

Bindery opens your existing Calibre `metadata.db` library directly and manages books, metadata, covers, annotations, format conversions, bibliographic repair, and e-reader transfers in a single standalone native binary—no Python runtime, no Qt, no Electron, and no Calibre installation required.

- **Drop-in Calibre compatibility:** Reads, writes, and creates [Calibre 9.21.0 SQLite libraries](rust/catalogue/assets/metadata_sqlite.sql) (schema 28) so Bindery and Calibre can share the same library folder.
- **Native Rust architecture:** Built on the [Rune](https://github.com/anomalyco/rune) native desktop UI toolkit with `#![forbid(unsafe_code)]` enforced across all 8 workspace crates (minimal OS FFI for USB volume discovery is isolated to tiny macOS and Windows mount helpers).
- **Local-first & zero DRM removal:** No accounts, no telemetry, and **zero DRM-removal code**. DRM-protected or encrypted EPUB, KFX, and Kindle files are cleanly refused for conversion and indexing and left untouched on disk.

---

## Features

| Area | Highlights |
| --- | --- |
| **Library Management** | Custom columns, virtual libraries, saved searches, category management, bulk metadata editing, duplicate detection & merging, library integrity checks, OPF database recovery, trash restore, Calibre template expressions, plugboards, and portable catalogue export (`CSV`, `XML`, `BIB`, `EPUB`, `KEPUB`, `AZW3`, `MOBI`, `PDF`). |
| **Formats & Conversion** | In-process ebook engine (`ebook-rs`) supporting **49 input extensions** and **29 output formats**, in-place embedded metadata editing across **22 extensions**, smart typography, regex search-and-replace, custom CSS, and 1200 × 1600 Unicode cover generation. [Details →](rust/formats/README.md) |
| **Full-Text Search & Annotations** | Incremental local SQLite FTS5 full-text search across book contents (including PDFs); browse, search, edit, import (PDF, Kobo, Kindle, KOReader), and export annotations as Markdown or W3C Web Annotations (`.jsonld`). |
| **Online Metadata & Covers** | Native HTTPS lookups across Amazon (15 regional markets), Google Books, Open Library, and Kindle hi-res covers (plus optional Google Images, Edelweiss, and direct Barnes & Noble NOOK URLs), with Calibre-compatible multi-edition merging and rate-limit handling. [Details →](rust/providers/README.md) |
| **Edition-Verified Repair** | 4-store bibliographic cleanup (**Apple Books**, **Google Books**, **Amazon Kindle**, **Barnes & Noble**) with **Merge** vs. **Wipe and rebuild** modes, per-book skip/review, cover comparison, deterministic per-field rules, and an optional downloadable **OnePass Qwen3 0.6B** (~408 MB, SHA-256 verified) local decision model. [Details →](rust/repair/README.md) |
| **E-Reader Transfers** | **Wireless SmartDevice** (KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro), **USB Mass Storage** (103 built-in profiles), **Kobo / KoboTouch** (KEPUB on send, shelves, covers, CSS), **Kindle** (USB & MTP, APNX page maps, Scribe notebooks), **Sony** (PRS-T1 & PRS-505), **USB MTP** (1,519 device IDs), **XTEINK X4** Wi-Fi PC Transfer, **Local folders**, and a metadata-only **Transfer debug log**. [Details →](rust/devices/README.md) |

- **Opening books:** Click **Open** (or press `V`) to open a book in your system's default reader application.
- **Intentionally out of scope:** Built-in ebook viewer, ebook editor, content server, CLI, news recipes, bookstore search ("Get Books"), email delivery, cloud AI/telemetry, Python templates, third-party plugins, Sony LRF/LRX, and Amazon Topaz.

---

## Quick Start

### Install a Prebuilt Release

Download the standalone archive for your platform from [GitHub Releases](https://github.com/therealparmesh/Bindery/releases) (every release includes `SHA256SUMS.txt` for checksum verification):

| Platform | Release Archive | Install & Launch |
| --- | --- | --- |
| **macOS** *(Apple Silicon / Intel)* | `bindery-macos-arm64.zip` · `bindery-macos-x86_64.zip` | Unzip and drag `Bindery.app` to `/Applications` *(requires macOS 14.0+)*. |
| **Windows** *(x64 / ARM64)* | `bindery-windows-x64.zip` · `bindery-windows-arm64.zip` | Extract the archive and run `bindery.exe`. |
| **Linux** *(x86_64 / ARM64)* | `bindery-linux-x86_64.tar.gz` · `bindery-linux-aarch64.tar.gz` | Extract the archive and run `./bindery` *(requires X11 or Wayland, a graphics driver, D-Bus, and standard desktop runtime libraries)*. |

On first launch, click **Open library…** to select an existing folder containing `metadata.db`, or **Create library** to start fresh.

### Run from Source

Requires the pinned Rust toolchain in [`rust-toolchain.toml`](rust-toolchain.toml) (installed automatically by `rustup`). On Linux, install the desktop development headers first:

```sh
sudo apt-get install -y pkg-config libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libwayland-dev
```

Then run Bindery from the repository root:

```sh
cargo run --locked --manifest-path rust/desktop/Cargo.toml
```

---

## Library and Export Safety

- **Copy vs. move across libraries:** Copying assigns a new UUID. Moving preserves the UUID and moves the original to the trash after saving to the destination. Create matching custom columns in the destination library first.
- **Merging books:** Merging preserves the target book's existing formats. Review different editions before removing duplicates. When supplementary files share a filename, check the `merge conflict` folder beside the original file.
- **Interrupted exports:** If a Save-to-Disk export stops mid-run, leave the hidden staging folder intact and retry with the same profile and destination. Bindery restores the interrupted book and preserves completed ones; if it detects an external edit, move that file aside and retry.
- **HTML archives and `.kfx-zip`:** Choose `HTMLZ` when Calibre needs to read title and author from an HTML archive. Stock Calibre 9.21.0 can skip hyphenated extensions such as `.kfx-zip` during database rebuilds.

---

## Architecture and Documentation

| Path | Crate / Role | Documentation |
| --- | --- | --- |
| `rust/desktop/` | `bindery` — Native Rune desktop application | *(This README)* |
| `rust/catalogue/` | `bindery-catalogue` — Calibre schema 28 SQLite library, FTS5, annotations, templates, exports | [`metadata_sqlite.sql`](rust/catalogue/assets/metadata_sqlite.sql) |
| `rust/formats/` | `bindery-formats` — Format conversion, embedded metadata, cover rendering, FTS & annotation extractors | [Format Support & Conversion](rust/formats/README.md) |
| `rust/devices/` | `bindery-devices` — USBMS, Kobo, Kindle, Sony, MTP, Wireless SmartDevice, XTEINK X4 & Folder transports | [Readers & Device Transfers](rust/devices/README.md) |
| `rust/providers/` | `bindery-providers` — Online metadata/cover sources, edition merging, rate limits, repair backends | [Metadata & Cover Sources](rust/providers/README.md) |
| `rust/repair/` | `bindery-repair` — 4-store edition verification, cover matching, optional local Qwen3 decision model | [Ebook Metadata Repair](rust/repair/README.md) |
| `rust/packager/` | `bindery-packager` — Standalone macOS `.app`, Linux `.tar.gz`, and Windows `.zip` packager | [`.github/workflows/release.yml`](.github/workflows/release.yml) |
| `rust/parity/` | Stock Calibre round-trip test harness & standalone Linux Xvfb container verification | [Calibre Compatibility & Verification](rust/parity/README.md) |
| `rust/shared/` | `bindery-shared` — Shared config-directory, advisory lock-path, Calibre `.py`/JSON config parser, and text/ISBN/ISO-639 helpers | — |

See also the [Security Policy](SECURITY.md) for vulnerability reporting, privacy posture, and network/filesystem safety guarantees.

---

## Build, Test, and Package

### Run Native Tests

Run all workspace test suites from the repository root:

```sh
for crate in shared formats catalogue providers repair devices packager desktop; do
  cargo test --locked --manifest-path "rust/$crate/Cargo.toml" || exit 1
done
```

On macOS or Windows, also test the native USB mount helper:

```sh
# macOS
cargo test --locked --manifest-path rust/devices/src/mounts/mac/Cargo.toml

# Windows
cargo test --locked --manifest-path rust/devices/src/mounts/win32/Cargo.toml
```

See [Calibre Compatibility & Verification](rust/parity/README.md) for the additional round-trip tests against stock Calibre 8.16.2 / 9.21.0 and the disposable Linux container verification harness.

### Package Standalone Builds

Standalone packages are written under `rust/dist/Standalone/` by default (see [`.github/workflows/release.yml`](.github/workflows/release.yml) for full release matrix targets, code signing, notarization, and Docker Linux packaging):

```sh
cargo run --locked --manifest-path rust/packager/Cargo.toml -- macos
cargo run --locked --manifest-path rust/packager/Cargo.toml -- windows
cargo run --locked --manifest-path rust/packager/Cargo.toml -- linux --target x86_64-unknown-linux-gnu
```

> [!TIP]
> Always run macOS packaging from the repository root so Cargo reads [`.cargo/config.toml`](.cargo/config.toml) (`MACOSX_DEPLOYMENT_TARGET=10.14.4` for Intel; Rust keeps macOS 11.0 for Apple Silicon).

---

## Uninstalling Cleanly

Bindery is self-contained and never installs background daemons or modifies your ebook files automatically. To remove it completely:

1. **Remove the optional local repair model (if downloaded):** Open **Library tools → Maintenance & integrity → Repair ebook metadata… → Repair settings… → Remove model**, or delete the cache directory below.
2. **Delete the application:** Remove `Bindery.app` (macOS) or the extracted `bindery` folder (Windows / Linux).
3. **Optionally remove Bindery's preferences, state, and caches:**

| Platform | Preferences & State *(UI state, FTS index, locks)* | Caches & Optional Local Model |
| --- | --- | --- |
| **macOS** | `~/Library/Preferences/bindery` | `~/Library/Caches/bindery` *(model in `models/`)* |
| **Windows** | `%APPDATA%\bindery` | `%LOCALAPPDATA%\bindery` *(model in `models/`, wireless cache in `cache/`)* |
| **Linux** | `~/.config/bindery` *(or `$XDG_CONFIG_HOME/bindery`)* | `~/.cache/bindery` *(or `$XDG_CACHE_HOME/bindery`; model in `models/`)* |

> [!NOTE]
> Your ebook library folders (`metadata.db` and books) and any existing Calibre profile directories are untouched when uninstalling Bindery. If you set `BINDERY_CONFIG_DIRECTORY`, `BINDERY_CACHE_DIRECTORY`, or `BINDERY_MODEL_DIR`, remove those custom paths instead.

---

## License

Licensed under [GPL-3.0-only](LICENSE). New libraries use [Calibre 9.21.0's SQLite schema](rust/catalogue/assets/metadata_sqlite.sql) so both applications can open the same library. See [COPYRIGHT](COPYRIGHT) for Bindery and upstream credits.
