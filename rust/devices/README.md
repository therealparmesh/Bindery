# Reader & Device Compatibility

`calibre-devices` implements Calibre Rune's native reader transports: **Wireless SmartDevice**, **USB Mass Storage**, **USB MTP**, **Local folders**, and **XTEINK X4** Wi-Fi transfer. Open **Devices** in the top navigation bar to connect or manage readers.

---

## Compatibility Matrix

| Transport / Reader Family | What's Supported | Parity & Hardware Notes |
| --- | --- | --- |
| **Wireless SmartDevice** *(KOReader, XTEINK X4 Pro, etc.)* | IPv4 listener with optional **Start at launch**, password auth, Bonjour/mDNS & UDP discovery, format negotiation, 30-day metadata cache, cover thumbnails, bidirectional streaming, read-status & last-read-date column sync, auto-refresh of updated formats, delete, and eject | Verified via independent loopback peers, mDNS browser, 24 stock sync cases, and packaged desktop checks. |
| **USB Mass Storage** *(103 built-in profiles)* | USB descriptor discovery (`nusb`) matched to mounted volumes on macOS (IOKit), Linux (sysfs), and Windows (PnP). Honors each model's format priority, folders, filename templates, FAT32 250-char path budgets, and `.metadata.calibre` cache | All 105 macOS/Linux & 106 Windows built-in driver registrations and upload paths match calibre 9.20. Physical hardware testing varies by model. |
| **Kobo & KoboTouch** | `KoboReader.sqlite` library browsing, store/archived/preview visibility, sideloaded shelf management, KoboTouch EPUB-to-KEPUB conversion on send, per-model cover generation (grayscale, 16-shade dither, PNG, letterboxing), CSS injection, and clean removal | Verified against stock KOBO & KOBOTOUCH databases, 65 cover cases (160 images), and full send/removal comparisons. |
| **Kindle (USB & MTP)** *(Kindle 2/DX/Fire, Paperwhite, Colorsoft, Scribe)* | Format routing (`documents`/`kindle`/`books`), MOBI/AZW & clear KFX cover upload/restore, APNX page maps (`fast`, `accurate`, `pagebreak`, `fixed`), Scribe notebook listing/download, and `.sdr` asset handling | Verified against stock Kindle USB and virtual MTP/WPD fixtures. Physical MTP firmware sessions require real hardware. |
| **Sony PRS-T1 & PRS-505** | Ordered collections and playlist updates, firmware database & XML cache updates, main + SD card ID coordination, and thumbnail generation | Verified across 12 stock collection & XML cache comparisons on main and SD storage. |
| **USB MTP** *(Generic, Kindle, NOOK, Supernote)* | Catalogue & folder browsing, multi-storage identity and caches, send/save/import/remove, and storage renaming (Unix `mtp-rs` + Windows WPD) | Verified against stock calibre MTP across Generic, Kindle, NOOK, and 4 Supernote virtual configurations. |
| **Bookeen, NOOK, WebOS, Alex, Pandigital, LumiRead** | Model-specific thumbnail formats and paths (including Bookeen packed 2-bit/4-bit payloads and WebOS dual sizes) | Verified against stock driver cover hooks. |
| **XTEINK X4 & X4 Pro** | Dedicated X4 HTTP file manager (auto-discovery or manual IP, destination folder, EPUB send with read-back check, browse/import/delete/eject). X4 Pro uses **Wireless reader** | Verified against the original XTEINK v1.0.0 plugin and simulated firmware across 12 protocol cases. |
| **Local Folder** | Connect any folder as a reader drive to browse, send, save, import, or remove books with metadata embedding and plugboards | Verified against stock calibre `FOLDER_DEVICE`. |

---

## Key Behaviors

- **Outgoing metadata & plugboards:** Transfers always prepare a temporary copy—your library file is never modified. Supported formats (EPUB, KEPUB, MOBI/PRC/AZW/AZW3/AZW4, DOCX, HTMLZ, TXTZ) receive fresh library metadata, cover artwork, and any matching metadata plugboards before upload.
- **Automatic conversion before send:** If a connected reader accepts none of a book's existing formats, Rune prompts to convert it to the reader's highest-priority format, attaches the converted file to the library, and delivers it. Declining leaves both library and reader untouched.
- **Safe transfers & rollback:** FAT32/Windows reserved filenames (`CON`, `AUX`, etc.) and 250-character path budgets are enforced automatically (preserving `.kepub.epub` extensions). Mounted transfers roll back on cache write failure, and SQLite device databases use a 10-second busy timeout.
- **KoboTouch settings:** Configure format priority, EPUB-to-KEPUB conversion conditions (supporting GPM templates), hyphenation limits, global and per-model CSS stylesheets, cover sizing/dithering, and store-book visibility directly from the mounted Kobo view. Settings save back to calibre's standard `device_drivers_KOBOTOUCH.py.json`.

---

## Verification

Run the native unit and integration tests (no calibre installation required):

```sh
cargo test --locked --manifest-path rust/devices/Cargo.toml
python3 rust/devices/tests/native_wireless.py
python3 rust/devices/tests/wpd_identity.py
```

Compare against a separate stock calibre 9.20 installation:

```sh
export CALIBRE_BIN_DIR="/path/to/calibre/bin"

python3 rust/devices/tests/contracts.py --rust-anything /path/to/rust-anything
python3 rust/devices/tests/transfer_hardening.py --rust-anything /path/to/rust-anything
python3 rust/devices/tests/send_metadata.py
python3 rust/devices/tests/convert_before_send.py
python3 rust/devices/tests/kobo_send.py
python3 rust/devices/tests/kobo_covers.py
python3 rust/devices/tests/kobo_shelves.py
python3 rust/devices/tests/kobo_removal.py
python3 rust/devices/tests/kindle.py
python3 rust/devices/tests/apnx.py
python3 rust/devices/tests/mtp_catalogue.py
python3 rust/devices/tests/sony.py
python3 rust/devices/tests/mounted_removal.py
python3 rust/devices/tests/legacy_covers.py
python3 rust/devices/tests/wireless_transfers.py
python3 rust/devices/tests/wireless_sync_refusal.py
python3 rust/devices/tests/wireless_composites.py
```

Platform-specific mount checks:
- **macOS:** `python3 rust/devices/tests/macos_volumes.py --disk-image`
- **Windows (or Wine):** `python3 rust/devices/tests/windows_inventory.py --calibre-debug /path/to/calibre-debug.exe`
- **XTEINK X4:** Set `XTEINK_SOURCE` to the checked-out `xteink` plugin folder and run `python3 rust/devices/tests/xteink.py --compare --rust-anything /path/to/rust-anything`.
