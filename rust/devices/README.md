# Reader & Device Compatibility

`bindery-devices` implements Bindery's native reader transports: **Wireless SmartDevice**, **USB Mass Storage**, **USB MTP**, **Local folders**, and **XTEINK X4** Wi-Fi transfer. Open **Devices** in the top navigation bar to connect or manage readers.

---

## Compatibility Matrix

| Transport / Reader Family | What's Supported | Notes |
| --- | --- | --- |
| **Wireless SmartDevice** *(KOReader, XTEINK X4 Pro, etc.)* | IPv4 listener with optional **Start at launch**, password auth, Bonjour/mDNS & UDP discovery, format & extra-extension negotiation, 30-day metadata cache, collections sync (`OPT_COLLECTIONS`), sideloaded `_new_book_` metadata fetch, cover thumbnails, batched uploads, read-status & calendar-date sync, auto-refresh of updated formats, delete, and graceful `NOOP` eject | Uses calibre's SmartDevice protocol over loopback/LAN. |
| **USB Mass Storage** *(103 built-in profiles)* | USB descriptor discovery (`nusb`) matched to mounted volumes on macOS (IOKit), Linux (sysfs), and Windows (PnP). Honors each model's format priority, folders, filename templates, model-specific path budgets, display names, drive information and metadata caches, **Update cached metadata**, and OS-native **Eject** | Matches all 105 macOS/Linux & 106 Windows built-in driver registrations from calibre 9.20. |
| **Kobo & KoboTouch** | `KoboReader.sqlite` library browsing, automatic metadata sync (series, `SeriesID`, `SeriesNumberFloat`, subtitle, book stats, core metadata), automatic collection sync (`collections_columns`, `collections_template` and `delete_empty_collections`), store/archived/preview visibility, KoboTouch EPUB-to-KEPUB conversion on send, per-model cover generation (grayscale, 16-shade dither, color/grayscale PNG, letterboxing), CSS injection (EPUB & KEPUB), and clean removal | Persists settings back to `device_drivers_KOBOTOUCH.py.json`. |
| **Kindle (USB & MTP)** *(Kindle 2/DX/Fire, Paperwhite, Colorsoft, Scribe)* | Format routing (`documents`/`kindle`/`books`), MOBI/AZW & clear KFX cover upload/restore, APNX page maps (`fast`, `accurate`, `pagebreak` and per-book method or page count), Scribe notebook listing/download, and KFX metadata from `.sdr` assets | Text-based APNX methods read uncompressed, PalmDOC and HUFF/CDIC records. They use fast estimates if the text is unreadable or exceeds the decoding limits. |
| **Sony PRS-T1 & PRS-505** | Ordered collections and playlist updates, firmware database & XML cache updates, main + SD card ID coordination, PRS-T1 periodical metadata and optional thumbnail refresh on reconnect | Preserves reading positions and reader-owned shelves. |
| **USB MTP** *(Generic, Kindle, NOOK, Supernote)* | Catalogue & folder browsing, multi-storage identity and caches, send/save/import/remove, and storage renaming (Unix `mtp-rs` + Windows WPD) | Tests use a virtual MTP device. Windows WPD needs runtime testing. |
| **Bookeen, NOOK, WebOS, Alex, Pandigital, LumiRead** | Model-specific thumbnail formats and paths (including Bookeen packed 2-bit/4-bit payloads and WebOS dual sizes) | Native cover encoders matching calibre driver hooks. |
| **XTEINK X4 & X4 Pro** | Dedicated X4 HTTP file manager (auto-discovery or manual IP, destination folder, EPUB & TXT send with auto-conversion, overwrite, and read-back check, browse/import/delete/eject). X4 Pro uses **Wireless reader** | Ported from the first-party XTEINK plugin. |
| **Local Folder** | Connect any folder as a reader drive to browse, send, save, import, or remove books with metadata embedding and plugboards | Uses calibre’s `FOLDER_DEVICE` metadata and path conventions. |

---

## Key Behaviors

- **Find USB and MTP readers** — On Linux, Bindery can ask UDisks to mount storage when one enabled USB storage profile matches. It skips MTP devices and volumes already mounted, including read-only mounts. Ejecting a reader never triggers mounting. On macOS, automatic discovery looks for writable, ejectable leaf volumes.
- **Kobo database recovery** — If SQLite reports an I/O failure opening the database, Bindery can read a temporary copy that includes committed changes in the write-ahead log. For writes it retries with exclusive locking. If the filesystem cannot lock the original database, the write fails safely.
- **Eject reader** — Bindery checks the current USB connection and ejects the reader’s other mounted volumes before the selected volume. If Bindery cannot associate the folder with a single reader, use the operating system to eject it. **Disconnect without ejecting** only closes the folder in Bindery.
- **Windows MTP** — Writes require explicit read-write access. Camera (DCF) and ROM storage remain read-only. Bindery checks Windows protection flags before replacement and deletion and requests nonrecursive deletion.

- **MTP discovery** — The Linux comparison checks the 1,519 vendor and product pairs in [the USB table](data/mtp_ids.json) against Calibre 9.20. The third field holds the libmtp flags for per-object listing, one-byte read padding and extended timeouts. The comparison checks IDs only. Mock USB tests cover padding and Samsung's 64-bit object sizes. Physical firmware behavior and USB resets remain unverified.
- **MTP history** — For readers with a serial number, Bindery remembers the reader name and connection time in `mtp_devices.json`. You can ignore a connected reader and restore it later from the MTP panel.
- **Transfer names** — Mounted storage, MTP and wireless readers share filename cleanup and shortening. Each transport accounts for its own path budget. Bindery protects Windows reserved names even when Calibre would write them unchanged.

- **Storage names**. Rename storage changes the Calibre display name for the selected mounted or MTP volume. Each card keeps its own identity. The operating system volume label stays unchanged.
- **USB metadata**. Readers that permit filename metadata use the final component of the save template for new books when metadata reading is disabled. Changed books are read again. Opening a generic writable reader reconciles external additions and removals with `metadata.calibre` and preserves an unreadable cache.
- **Kobo imports**. Adding a sideloaded `.kepub.epub` to the library removes Kobo markup on a private copy. Encrypted books retain their original bytes. If cleanup fails, the original is imported with a warning. Saving a reader file directly keeps its original bytes.

- **Existing book files** — Mounted storage, MTP, wireless readers and Xteink X4 allow replacement only when the reader record and incoming book have matching, nonempty UUIDs. If either UUID is missing or they differ, Bindery skips the transfer and reports the filename. Choose a different filename to keep both books. Removing the old file first also allows a new transfer. Reader identity comes from the device inventory or catalogue. A stale record cannot prove the file contents are unchanged.
- **Sony PRS-505 storage cards** — When main storage and cards are available together, Bindery reserves distinct source and record IDs, updates playlist references and preserves reading positions. Duplicate record IDs within one card stop the repair before any index is written.
- **Sony PRS-T1 database repair** — Sending a book or syncing a cached library repairs IDs below the storage range and updates linked annotations, bookmarks and collections in the same transaction. As in calibre, sync removes orphaned collection links and reading records with no matching book. Dictionary history and deleted markups are exempt from orphan cleanup.
- **Kobo reading status** — During automatic management, the original Kobo driver maps `Im_Reading`, `Read`, `Closed` and `Shortlist` tags to firmware fields. It limits resets to matched books on the selected storage. KoboTouch applies explicit reading status from configured collections and leaves progress intact when no status is selected.
- **Kobo collections** — Manual management preserves empty shelves. Multiple template results use `:@:` as the separator, so names can include commas. Database updates respect the configured firmware and schema checks.
- **Kindle downloads** — Importing a multipart KFX book from mounted storage or MTP keeps the book and its companion KFX files and voucher together in a KFX-ZIP. Personal notes and reading state stay on the reader. Saving a file separately copies only the selected file.
- **Reader storage** — Bindery uses the reader’s drive information and firmware markers before applying model-specific card ordering. BOOX and connected folders use hidden `.metadata.calibre` and `.driveinfo.calibre` files. Older unhidden Bindery records remain readable when the hidden files are absent. On connection the drive record keeps its name and UUID and records the current mount path, as in calibre.
- **Android reading apps** — On the Devices page, select Kindle or EPUB separately for USB storage and MTP. Kindle prioritizes the app’s formats and folders. EPUB restores Calibre’s defaults. Per-device MTP preferences still take priority.
- **Reader capacity** — Check storage requests total and free space from a connected wireless reader. If the reader declines, the session stays open.
- **Wireless connections** — After five failed handshakes from one IP address, restart wireless sharing to accept connections from that address again. A successful handshake resets the count.
- **Wireless ports** — Automatic mode tries port 9090, then other ports if it is busy. An explicitly chosen port stays fixed.
- **Damaged reader metadata** — Bindery can list files on a folder device even when its metadata cache fails to parse. Back up and repair the cache before sending, removing or updating books. Bindery leaves unreadable drive information in place when connecting.
- **Outgoing metadata & plugboards:** Transfers always prepare a temporary copy—your library file is never modified. Supported formats (EPUB, KEPUB, MOBI/PRC/AZW/AZW3/AZW4, KFX, PDF, DOCX, HTMLZ, TXTZ, FB2/FBZ, ODT, RTF, PDB) receive fresh library metadata, cover artwork, and any matching metadata plugboards before upload.
- **Mounted reader annotations** — Import highlights, notes and bookmarks from Kobo, Kindle and KOReader. Kindle imports include My Clippings.txt and MOBI (.mbp), Topaz (.tan) and PDF (.pdr) bookmark files. For matching books, Bindery saves the bookmark file and refreshes the reading summary in the book’s comments. An existing library UUID takes precedence over title matching. The My Clippings book is updated only when its author is Kindle and it carries the Clippings tag.
- **Automatic conversion before send:** If a connected reader accepts none of a book's existing formats, Bindery prompts to convert it to the reader's highest-priority format, attaches the converted file to the library, and delivers it. Declining leaves both library and reader untouched.
- **Safe transfers & rollback:** FAT32/Windows reserved filenames (`CON`, `AUX`, etc.) and path limits (250 characters on mounted storage and 230 on MTP) are enforced automatically (preserving `.kepub.epub` extensions). Mounted transfers check the staged payload and any book backup against available space, reserving 2 MiB on main storage or 1 MiB on a card. They roll back on cache write failure, and SQLite device databases use a 10-second busy timeout.
- **KoboTouch settings:** Configure format priority, EPUB-to-KEPUB conversion conditions (supporting GPM templates), global and per-model CSS stylesheets, KEPUB hyphenation limits, cover sizing/dithering, and store-book visibility directly from the mounted Kobo view. Conversion on send also honors the justification preference imported from calibre’s `conversion/kepub_output.py`.

---

## Testing

```sh
cargo test --locked --manifest-path rust/devices/Cargo.toml
```

The storage regression test sends a supported book through each of the 103 USB profiles and the local folder driver. It reconnects, checks the book identity, resends, checks for duplicates, then removes the book and reconnects again. It uses temporary directories and sample firmware databases. Separate tests cover card scanning, virtual MTP storage and the SmartDevice protocol over TCP. Physical device discovery, firmware indexing and cable disconnection still need hardware testing.

The Linux compatibility suite compares generated paths with Calibre for every mounted profile and tests MTP and SmartDevice paths across templates, tags, long titles and Unicode. To include these tests, set `CALIBRE_CURRENT_BIN` and `CALIBRE_LEGACY_BIN` to the corresponding Calibre binary directories and run the device tests with `-- --include-ignored`.
