# Readers and Device Transfers

`bindery-devices` implements Bindery's native e-reader transports in pure Rust (`#![forbid(unsafe_code)]`; OS-specific USB volume lookup is isolated to small `src/mounts/mac` and `src/mounts/win32` crates). Open **Devices** in Bindery's top navigation bar to connect and manage readers across macOS, Linux, and Windows.

---

## Supported Transports and Readers

| Transport / Family | Capabilities | Notes |
| --- | --- | --- |
| **Wireless SmartDevice** *(KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro, etc.)* | IPv4 listener (**Start at launch** on by default), challenge-response password auth, Bonjour/mDNS and UDP discovery, format negotiation, 30-day metadata cache, collections sync, sideloaded metadata fetch, cover thumbnails, batched uploads, read-status & date sync, auto-refresh, delete, and graceful eject | Speaks Calibre's SmartDevice protocol v1 over loopback/LAN with any compatible client or firmware. |
| **USB Mass Storage** *(103 built-in profiles)* | USB descriptor discovery matched to mounted volumes on macOS (IOKit), Linux (sysfs + UDisks), and Windows (PnP/SetupAPI); per-model format priority, folders, filename templates, path budgets, drive info, metadata caches, **Sync metadata to reader**, OS-native **Eject**, and `USER_DEFINED` USB IDs | Matches all 105 macOS/Linux and 106 Windows built-in driver registrations from Calibre 9.20.0. |
| **Kobo & KoboTouch** | `KoboReader.sqlite` browsing, automatic metadata and shelf/collection sync, store/archived/preview visibility, EPUB-to-KEPUB conversion on send, per-model cover generation & dithering, CSS/hyphenation injection, and clean removal | Persists settings in `device_drivers_KOBOTOUCH.py.json` (with `KOBOTOUCHEXTENDED` fallback). |
| **Kindle (USB & MTP)** *(Kindle 2/DX/Fire, Paperwhite, Colorsoft, Scribe)* | Format routing (`documents`/`kindle`/`books`), MOBI/AZW and DRM-free KFX cover upload & restoration (`amazon-cover-bug`), APNX page maps (`fast`, `accurate`, `pagebreak`), Scribe notebook listing/download (`.notebooks`), KFX metadata from `.sdr` sidecars, and read-only collection listing | Text-based APNX falls back to fast estimates if book text is unreadable or exceeds decode limits. |
| **Sony PRS-T1 & PRS-505** | Ordered collections and playlist updates, firmware SQLite (`books.db`) and XML (`media.xml`/`cache.xml`) cache updates, main + SD card ID coordination, periodical metadata, and optional thumbnail refresh | Preserves reading positions and reader-owned shelves. |
| **USB MTP** *(Generic, Kindle, NOOK, Supernote)* | Catalogue and folder browsing, multi-storage identity and caches, send/save/import/remove, and storage renaming across 1,519 known device IDs ([`data/mtp_ids.json`](data/mtp_ids.json)) | Uses vendored `mtp-rs` on Unix and Windows WPD on Windows (Windows WPD requires hardware testing). |
| **Bookeen, NOOK, webOS, Alex, Pandigital, LumiRead** | Model-specific cover/thumbnail encoders (including Bookeen packed 2-bit/4-bit payloads and webOS dual sizes) | Native encoders matching Calibre driver hooks. |
| **XTEINK X4 (PC Transfer)** | Stock-firmware HTTP file manager: auto-discovery (`e-paper.local` / `192.168.3.3`) or manual IP, destination folder, EPUB or TXT transfer with auto-conversion, reader-identity pinning, checksum-guarded overwrites, full SHA-256 read-back verification, browse/import/delete/eject | Ported from `therealparmesh/calibre-plugins`. X4 Pro and CrossPoint firmware use **Wireless reader**; wired USB transfer uses **USB e-readers** / **Local folder**. |
| **Local Folder** | Connect any directory as a reader drive to browse, send, save, import, or remove books with embedded metadata and plugboards | Uses Calibre's `FOLDER_DEVICE` metadata and path conventions. |

---

## Wireless SmartDevice Setup

- **Start at launch** is shared by all Calibre SmartDevice clients (KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro, etc.). Bindery starts listening automatically when a library opens unless disabled in saved preferences. Changing the toggle applies to future launches; click **Stop wireless connection** to end the active session immediately.
- Open the Calibre Wireless / Calibre Transfer menu on your reader and search for your computer (Bonjour/mDNS or UDP discovery) or enter its LAN IP and port.
- **Automatic port selection** tries `9090` first and falls back to another available port if busy (or excluded on Windows). Configuring an explicit fixed port keeps it fixed.
- **Profile sharing:** If Bindery has no saved SmartDevice profile, it reads existing Calibre settings (password, bind address, port). Setting `BINDERY_CONFIG_DIRECTORY` keeps Bindery isolated.
- **Shared-network security:** Configure a password on shared networks. After **5 failed handshakes** from the same IP address, that IP is locked out until wireless sharing is restarted.

---

## Transfer Safety & Platform Behavior

- **Originals stay untouched:** Bindery writes metadata, covers, and plugboards into the outgoing transfer copy when supported by the format and reader.
- **UUID-verified replacements:** Overwriting an existing book requires a matching UUID; if either side lacks one or the UUIDs differ, choose another filename or remove the reader copy first. New XTEINK X4 uploads also store a SHA-256 checksum and verify the full file by reading it back after upload.
- **Failure recovery:** If a transfer fails, check the reader before retrying. If Bindery reports a backup path, copy that file somewhere safe before unplugging or clearing temp files.
- **Auto-conversion on send:** When a reader accepts none of a book's formats, Bindery prompts to convert to the reader's top-priority format, attaches the converted format to your library, and sends it. Declining leaves both library and reader untouched.
- **Filename, path-budget & space guards:** Protects Windows/FAT32 reserved names (`CON`, `PRN`, `AUX`, `NUL`, etc.) and enforces transport path budgets—up to **250** characters on mounted storage (**185** on KoboTouch, **201** on Sony PRS-505) and **230** on MTP—while preserving `.kepub.epub` extensions. Mounted transfers reserve **2 MiB** free space on main storage (**1 MiB** on cards) and roll back if metadata cache writes fail.
- **USB scanning & ejection:** **Scan for USB readers** mounts matching unmounted volumes via UDisks on Linux and matches writable, ejectable volumes via IOKit on macOS and PnP/SetupAPI on Windows. **Eject** unmounts a reader's companion volumes before the selected volume; **Close folder** disconnects a local folder inside Bindery without unmounting.
- **Kobo database resilience & settings:** Reads a verified private snapshot (including committed WAL frames) if SQLite hits filesystem I/O errors and retries writes with exclusive locking, while refusing symlinked database paths. Configure KoboTouch formats, folder layout, KEPUB conversion, and covers under **Transfer settings…** (existing Calibre CSS, hyphenation, cover, and store-visibility keys in `device_drivers_KOBOTOUCH.py.json` are preserved and honored).
- **Kindle multipart imports & annotations:** Importing a multipart KFX book bundles the book, companion KFX files, and voucher into `.kfx-zip` while leaving notes and reading state on the Kindle. Mounted annotation import supports **Kobo** (`KoboReader.sqlite`), **Kindle** (`My Clippings.txt`, `.mbp`, `.tan`, `.pdr`), and **KOReader** (`.sdr/*.lua`).
- **Android reading apps:** Choose Kindle or EPUB defaults independently for USB mass storage and MTP on the **Devices** page; per-device MTP settings take priority.
- **Damaged caches:** Bindery still lists books on a folder device if its metadata cache fails to parse. Back up and repair the cache before sending, updating, or removing books.

---

## Transfer Debug Log

Bindery keeps the most recent **512** single-line, metadata-only device events (USB discovery changes, OS eject steps, USBMS/Kobo/Kindle/Sony sends and rollbacks, MTP, Wireless SmartDevice, XTEINK X4, and auto-conversion) in an in-memory ring buffer. View, copy, or clear it under **Devices → Advanced device settings → Transfer debug log**.

For live mirroring outside the UI, set `BINDERY_DEVICE_LOG`:

```sh
# Mirror to standard error
BINDERY_DEVICE_LOG=1 cargo run --locked --manifest-path rust/desktop/Cargo.toml

# Append to a log file
BINDERY_DEVICE_LOG=/tmp/bindery-device.log cargo run --locked --manifest-path rust/desktop/Cargo.toml
```

Wireless passwords, password hashes, and book contents are never written to the log.

---

## Testing & Verification

```sh
cargo test --locked --manifest-path rust/devices/Cargo.toml
# Platform mount helpers:
cargo test --locked --manifest-path rust/devices/src/mounts/mac/Cargo.toml    # macOS
cargo test --locked --manifest-path rust/devices/src/mounts/win32/Cargo.toml  # Windows
```

See [Calibre Compatibility & Verification](../parity/README.md) for the full automated parity suite covering all 103 USB profiles, the folder driver, 1,519 MTP IDs, virtual MTP readers, and wireless loopback transfers. Physical USB enumeration, firmware indexing, Windows WPD, and cable disconnect behavior still require hardware testing.
