# Readers and Device Transfers

`bindery-devices` implements Bindery's native reader transports: **Wireless SmartDevice**, **USB Mass Storage**, **USB MTP**, **Local folders**, and **XTEINK X4** Wi-Fi transfer. Open **Devices** in the top navigation bar to connect and manage readers.

## Supported Transports and Readers

| Transport / Family | Capabilities | Notes |
| --- | --- | --- |
| **Wireless SmartDevice** *(KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro, etc.)* | IPv4 listener (**Start at launch** on by default), password auth, Bonjour/mDNS and UDP discovery, format negotiation, 30-day metadata cache, collections sync, sideloaded metadata fetch, cover thumbnails, batched uploads, read-status and date sync, auto-refresh, delete, and graceful eject | Uses Calibre's SmartDevice protocol over loopback/LAN for any compatible reader or firmware. |
| **USB Mass Storage** *(103 built-in profiles)* | USB descriptor discovery matched to mounted volumes on macOS (IOKit), Linux (sysfs), and Windows (PnP); per-model format priority, folders, filename templates, path budgets, drive info, metadata caches, **Sync metadata to reader**, and OS-native **Eject** | Matches all 105 macOS/Linux and 106 Windows built-in driver registrations from Calibre 9.20.0. |
| **Kobo and KoboTouch** | `KoboReader.sqlite` browsing, automatic metadata and collection sync, store/archived/preview visibility, EPUB-to-KEPUB conversion on send, per-model cover generation and dithering, CSS injection (EPUB and KEPUB), and clean removal | Persists settings to `device_drivers_KOBOTOUCH.py.json`. |
| **Kindle (USB and MTP)** *(Kindle 2/DX/Fire, Paperwhite, Colorsoft, Scribe)* | Format routing (`documents`/`kindle`/`books`), MOBI/AZW and DRM-free KFX cover upload/restore, APNX page maps (`fast`, `accurate`, `pagebreak`), Scribe notebook listing/download, and KFX metadata from `.sdr` assets | Text-based APNX falls back to fast estimates if text is unreadable or exceeds decode limits. |
| **Sony PRS-T1 and PRS-505** | Ordered collections and playlist updates, firmware database and XML cache updates, main + SD card ID coordination, periodical metadata, and optional thumbnail refresh | Preserves reading positions and reader-owned shelves. |
| **USB MTP** *(Generic, Kindle, NOOK, Supernote)* | Catalogue and folder browsing, multi-storage identity and caches, send/save/import/remove, and storage renaming (Unix `mtp-rs` and Windows WPD) | Verified against a virtual MTP device; Windows WPD requires hardware testing. |
| **Bookeen, NOOK, WebOS, Alex, Pandigital, LumiRead** | Model-specific thumbnail formats and paths (including Bookeen packed 2-bit/4-bit payloads and WebOS dual sizes) | Native cover encoders matching Calibre driver hooks. |
| **XTEINK X4 (PC Transfer)** | Dedicated stock-firmware HTTP file manager (auto-discovery or manual IP, destination folder, send selected books as EPUB or TXT with conversion, overwrite checks, read-back verification, browse/import/delete/eject) | Ported from the `therealparmesh/calibre-plugins` XTEINK plugin. XTEINK models or firmware with Calibre Transfer (such as X4 Pro or CrossPoint) use **Wireless reader**; wired USB transfer uses **USB e-readers** / **Local folder**. |
| **Local Folder** | Connect any folder as a reader drive to browse, send, save, import, or remove books with metadata embedding and plugboards | Uses Calibre's `FOLDER_DEVICE` metadata and path conventions. |

## Wireless Setup

- **Start at launch** is shared by all Calibre SmartDevice readers (KOReader, Calibre Companion, CrossPoint, XTEINK X4 Pro, and any other SmartDevice client). Bindery starts listening when a library opens unless saved settings disable it. Changing the toggle applies to future launches; use **Stop wireless connection** to stop the active session.
- On readers with Calibre Wireless / Calibre Transfer, open the wireless transfer menu, search for this computer (or enter its IP/port), and connect.
- Automatic port selection tries `9090` first, then falls back to another open port if busy. An explicit port stays fixed.
- If Bindery has no saved wireless profile, it imports Calibre's SmartDevice settings (password, bind address, and port). An explicit `BINDERY_CONFIG_DIRECTORY` stays isolated. Set a password on shared networks.
- After five failed handshakes from the same IP address, restart wireless sharing to accept connections from that address again.

## Safety and Compatibility Behavior

- **Originals stay in the library.** Bindery applies metadata, covers, and plugboards to the outgoing copy when the format and reader support them.
- **Replacing books requires a matching UUID.** If either book lacks an identifier or the identifiers differ, choose another filename or remove the reader copy first. For new X4 transfers, Bindery also saves a checksum and checks it before replacing the file.
- **If a transfer fails**, check the reader before retrying. If Bindery reports a backup path, copy that file somewhere safe before disconnecting the reader or clearing temporary files.
- **Automatic conversion on send:** If a reader accepts none of a book's formats, Bindery prompts to convert to the reader's top-priority format, attaches the result to the library, and sends it. Declining leaves both library and reader untouched.
- **Filename and space protection:** Enforces FAT32/Windows reserved names (`CON`, `AUX`, etc.) and transport path budgets (up to 250 characters on mounted storage — 185 on KoboTouch and 201 on Sony PRS-505 — and 230 on MTP) while preserving `.kepub.epub` extensions. Mounted transfers verify free space before writing (reserving 2 MiB on main storage, 1 MiB on cards) and roll back if the cache write fails.
- **USB discovery and ejection:** **Scan for USB readers** mounts matching unmounted volumes via UDisks on Linux and scans writable, ejectable leaf volumes on macOS. **Eject** unmounts a reader's companion volumes before the selected volume; **Close folder** only disconnects it inside Bindery.
- **Kobo specifics:** Recovers from SQLite I/O errors by reading a temporary copy (including WAL commits) and retrying writes with exclusive locking. Configure KoboTouch accepted formats, folder layout, EPUB-to-KEPUB conversion, and cover upload from **Transfer settings…** on the mounted Kobo view (existing Calibre CSS, hyphenation, cover, and store-visibility settings in `device_drivers_KOBOTOUCH.py.json` are preserved and honored automatically).
- **Kindle and annotations:** Importing a multipart KFX book bundles the book, companion KFX files, and voucher into a `.kfx-zip` archive while leaving notes and reading state on the reader. Mounted annotation imports support Kobo, Kindle (`My Clippings.txt`, `.mbp`, `.tan`, `.pdr`), and KOReader.
- **Android reading apps:** On the Devices page, choose Kindle or EPUB defaults separately for USB storage and MTP. Per-device MTP preferences take precedence.
- **Damaged caches:** Bindery can list files on a folder device even if its metadata cache fails to parse. Back up and repair the cache before sending, removing, or updating books.

## Transfer Diagnostics

- Bindery keeps the most recent 512 single-line metadata-only device events (USB discovery changes, OS eject steps, USBMS/Kobo/Kindle/Sony sends and rollbacks, MTP, Calibre Wireless, XTEINK X4, and auto-conversion) in memory. Copy or clear them from **Devices → Advanced device settings → Transfer debug log**.
- Set `BINDERY_DEVICE_LOG=1` (or `stderr`) to mirror live logs to standard error, or `BINDERY_DEVICE_LOG=/path/to/device.log` to append to a file. Wireless passwords, hashes, and book contents are never logged.

## Verification

The [Calibre compatibility suite](../parity/README.md) tests all 103 USB profiles, the folder driver, 1,519 MTP vendor/product IDs ([`data/mtp_ids.json`](data/mtp_ids.json)), and wireless loopback transfers. Physical USB discovery, firmware indexing, and cable disconnection still require hardware testing.
