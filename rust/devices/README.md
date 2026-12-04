# Reader support

Rune runs its own Rust wireless server, mounted-reader transfers and MTP sessions. Open **Devices** from the library. Wireless discovery and USB enumeration start when selected. The reader must support calibre's SmartDevice protocol for a wireless connection. An OPDS library uses a different protocol.

## Compatibility matrix

| Connection or model | Available in Rune | Evidence and remaining requirements |
| --- | --- | --- |
| Wireless SmartDevice | IPv4 manual connection, optional password, Bonjour and UDP discovery, library identity, negotiated formats, book list and metadata cache, cover thumbnails, streamed transfers in both directions, library import, refresh, delete, eject and reconnect | Independent loopback peer, separate Bonjour browser, and scripted Rune UI. Mobile apps, Wi-Fi multicast routing, firewalls, reader-specific sync metadata and actual mobile apps still require verification. Modern path-based and older UUID/extension cache entries persist for 30 days across listener restarts. The reader may request UUID filenames. Rune can update details and artwork for existing copies without transferring the ebook again. Numeric, series and multivalue custom fields were compared with the original wire codec. Computed columns, reading-state sync and automatic book-format sync remain incomplete. |
| Local folder | Choose a folder, browse books, send a library format, save a file, import it into the library or remove the selected device copy | Compared with the original folder driver on a disposable library. Supports format preference order, subdirectories and common save-template fields. Outgoing EPUB and KEPUB copies receive current library metadata and artwork. Advanced templates, plugboards and embedding edited fields in other book formats remain incomplete. |
| USB mass storage | Detect matching USB descriptors and use the mounted main storage or card. On Linux the native code associates a mount with the exact USB ancestor through mountinfo and block-device sysfs. An unambiguous match with a known storage marker opens automatically. Native profiles use the model's format order, destination directories, scan directories, filename rules and metadata cache | The inventory records 103 mass-storage profiles across platforms. Stock main and both card upload paths match for all 102 macOS/Linux profiles (306 comparisons) and all 103 Windows profiles (309 comparisons), including Windows-only MiBuk Wolder. macOS and Windows require manual volume selection. An independent removal fixture matched the original book and companion deletions for the connected folder and 98 file-based USB profiles. Sony and Kobo use their firmware catalogues during removal. Hardware ejection, some vendor-specific probes, firmware variants and physical devices need verification. Multiple matches require selection. |
| Kindle 2 family, DX and Fire on mounted USB | MOBI/AZW and unencrypted KFX cover identification, cover cache and restore on the Kindle 2 family, fast, accurate, pagebreak and fixed-count APNX generation, newer-model sidecar placement, collection display, AZW3/KFX listing, and exclusion of assets inside .sdr folders | A generated MOBI matched the original APNX header and every page offset after normalizing its random GUID. The thumbnail name matched stock. Reopening restored the missing cover. Stock 9.20 produces identical APNX bytes for all tested fast, accurate, pagebreak and fixed-count maps, including per-book method/count overrides. The DX and Fire drivers intentionally omit cover uploads. |
| Kobo and KoboTouch | Read downloaded main-store titles and shelves from KoboReader.sqlite. Add an indexed sideloaded book to existing or new user shelves, remove a named membership, or apply the configured collection columns to that book. For SD shelf edits, select the reader’s main database volume. Send a book to the selected main storage or SD card, list sideloaded files, save and import them. Recognize .kepub.epub filenames and Kobo filename rules. KoboTouch uses native EPUB-to-KEPUB conversion by default. | Confirmed removal of sideloaded main and SD titles removes the selected file, applicable cached covers, chapters and firmware records. Stock database results matched on KOBO 53/170 and KOBOTOUCH 53/222, including protected store titles and unrelated reading data. File delivery preserves the firmware database. The reader indexes new files after disconnect. Shelf edits operate on the selected sideloaded book, honor text/integer booleans across firmware versions, and preserve purchased titles, unrelated shelves and bookmarks. Version and schema checks precede writes. Firmware-specific cover-image caches, other database fields, conditional template evaluation, advanced CSS and some store-content types remain incomplete. |
| Sony PRS-T1 family | Read and update the selected book in Sony_Reader/database/books.db, preserve existing rows and reading positions, add collection memberships, write cover thumbnails, and support internal memory and SD-card ID ranges | Disposable main/SD databases passed send, resend, title, cover, shelf and existing-row checks. Selected deletion matched the original driver’s cleanup across book, collection and reading-state tables. Full firmware migrations, timezone correction, reordering complete collections, and maintaining unrelated rows remain outside the transfer path. |
| Sony PRS-505 family | Read and update book records and playlists in the firmware XML caches. Preserve existing IDs and unrelated XML. When sending to a card, select both the card and main volume for the shared ID counter. Support optional thumbnail files and cacheExt entries. | A separate stock calibre XMLCache opened main and card after upload and deletion, confirmed the selected book and its playlist links were removed, and retained the existing playlist. Whole-library playlist rebuilds, complex collection templates, timezone heuristics and physical Sony firmware still need verification. |
| Amazon Kindle over USB MTP | Detect USB vendor 1949, select formats in the original priority order, route to documents, kindle or books, and use device-specific format and folder preferences. Upload MOBI/AZW and unencrypted KFX covers, cache the thumbnails, write the original path-to-cover index, and send MOBI APNX page maps with custom method and count settings into .sdr directories. Reconnecting restores missing or changed-size covers. Removal uses the stored path index to clean the selected cover and preserves artwork referenced by another index. | On a virtual MTP reader, two sends, download and reconnect succeeded. Original MTP driver hooks independently confirmed the seven preferred formats, destination, MOBI cover, two kinds of KFX identity, thumbnail dimensions, index bytes and APNX header/page offsets. Physical Paperwhite, Colorsoft, Scribe and Windows WPD sessions, encrypted or companion-only KFX metadata, Scribe notebooks and on-device collection handling remain unverified or incomplete. |
| USB MTP | Choose the device, internal storage or removable storage, navigate folders, send, save, import and remove books. Original NOOK and Supernote folder/format priorities and per-device preferences are used for the default route; non-Kindle readers also allow explicit folder selection | Virtual MTP reader transferred a multi-chunk payload byte-for-byte and detected an existing destination. Native USB on macOS/Linux and Windows WPD are used by mtp-rs. Permissions, real WPD sessions, stock NOOK, Supernote and generic destination/format rules passed independent fixtures. Custom MTP collection handling, notebooks, device history and physical readers still need verification. |
| Bookeen Cybook/Orizon/Muse/Diva, original NOOK, WebOS, Alex, Pandigital/PD Novel Kobo and Acer LumiRead | Write each model’s native thumbnail format at its expected path | Compared the ten real driver hooks on an isolated library. Paths and dimensions matched, including both WebOS sizes. Bookeen packed 2-bit and 4-bit payloads matched byte-for-byte for the test image. Synthesized covers for absent library artwork can differ visually. |
| XTEINK X4 and X4 Pro | Devices → XTEINK offers the stock X4 HTTP file manager with automatic discovery or manual address, destination selection, EPUB send and read-back verification, EPUB/TXT listing, library matching, saving, importing, folder browsing, confirmed deletion and eject. X4 Pro uses the generic Wireless controls alongside other SmartDevice readers. | The original v1.0.0 plugin was exercised in stock calibre 9.20 against its own simulated firmware. Independent Rust Anything recordings cover twelve protocol scenarios. Rune's UI sent from the same stock-created library, preserving chapter contents and applying current book details. Saved bytes matched the reader payload. Identification and discovery on physical readers still need hardware. |

Mounted storage, MTP and Wi-Fi each send a temporary copy of an EPUB or KEPUB. Current catalogue fields and artwork are embedded through the shared EPUB editor. Signed EPUBs retain their original bytes. Other book payloads carry their original embedded metadata. Wireless readers also receive a separate structured metadata record and negotiated thumbnail.

The clean calibre 9.20.0 macOS registry contains 105 built-in registrations. Each row in [the inventory](data/drivers.json) includes its reported platforms, class name, raw USB IDs, and the hooks that differ from the base mass-storage driver. Linux and macOS each have 105 registrations. The official Windows 9.20 executable reports 106, including the Windows-only MiBuk Wolder; the native registry matches its class priority order. For MTP the generator combines the platform lists from calibre’s Unix driver and its separately loaded Windows WPD driver. Manufacturer model names and firmware variants are more numerous than the class registrations. The inventory does not load external add-ons.

The pure Rust device path uses [nusb](https://docs.rs/nusb) for USB descriptor discovery, [mtp-rs](https://docs.rs/mtp-rs) for MTP/WPD, [mdns-sd](https://docs.rs/mdns-sd) for service advertisements and [RustCrypto SHA-1](https://docs.rs/sha1) for the existing SmartDevice challenge and Kindle collection IDs.

## Verify

Run these commands from the repository root. The native protocol and virtual MTP tests require no calibre installation or attached reader.

```sh
cargo test --manifest-path rust/devices/Cargo.toml --lib
python3 rust/devices/tests/native_wireless.py
cargo build --manifest-path rust/desktop/Cargo.toml
cargo build --manifest-path rust/app/Cargo.toml
python3 rust/devices/tests/wireless_launch.py
python3 rust/devices/tests/wireless_launch.py --epub
```

For an independently resolved Bonjour check, run `native_wireless.py --mdns` using a Python environment with `zeroconf` installed. The network fixtures bind IPv4 loopback. The UI check sets its runtime executable path to a nonexistent directory and uses the native CLI to create a temporary library. Set `CALIBRE_RUNE_DESKTOP` and `CALIBRE_RUNE_CLI` to test a different build. The `--epub` case edits a library book’s metadata and artwork, then opens the transmitted archive with an independent reader. It checks preserved OPF fields and resources, the original full-resolution cover bytes and the untouched library format. Add `--protocol` to run the same archive checks directly against the Rust driver fixture.

A separate test runs the released KOReader 2026.07.1 Linux desktop client in Docker Desktop and invokes its ordinary wireless connect action. Two password-protected pairings span a restart of both processes. The test sends TXT and EPUB, updates title and authors without changing the TXT file’s modification time, returns the exact EPUB to the host, verifies the persisted metadata and two-book inventory, and removes both titles. The same released client paired with the desktop UI’s general wireless startup preference on a fresh launch and after opening a library. In both cases the UI send reached the client byte-for-byte. Run the KOReader fixture with `--desktop` and the desktop executable in place of the protocol fixture to repeat this comparison. The client package is the official ARM64 Debian release with SHA-256 `b30c0d726aae3239cedf5a453642996ea53c2b1ed1b70ab679b4f5d972bccaf4`. The stock reader is present only in the test environment. [KOReader release](https://github.com/koreader/koreader/releases/tag/v2026.07.1) · [Client test](tests/koreader.py)

### XTEINK source comparison

The first-party [XTEINK source](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/xteink) is compiled into the native app. Its original source and firmware simulator are only needed for tests. Set `XTEINK_SOURCE` to the checked-out `xteink` directory and `CALIBRE_BIN_DIR` to the original calibre 9.20 binaries. Use Python 3.11 or later for the comparison scripts.

```sh
cargo build --locked --manifest-path rust/devices/Cargo.toml --example xteink_fixture
cargo build --locked --manifest-path rust/desktop/Cargo.toml
python3 rust/devices/tests/xteink.py --compare --rust-anything /path/to/rust-anything
python3 rust/devices/tests/xteink_desktop.py
python3 rust/devices/tests/wireless_launch.py --autostart --epub
python3 rust/devices/tests/wireless_launch.py --open-later --epub
```

The protocol comparison tests a legacy status page, an unavailable card, changed identity, invalid directory names, missing folders, unknown sizes, filename conflicts, read-back, repeated sends, interrupted transfers, silent writes, same-length corruption and recursive removal. The desktop test checks the original plugin and native app against the same loopback firmware. The general wireless control test enables wireless at launch, restarts Rune and pairs a password-authenticated independent SmartDevice peer.

### Compare with the original

Set `CALIBRE_BIN_DIR` to a pinned calibre 9.20.0 binary directory for reference tests. These programs create isolated configurations, device folders and libraries.

```sh
python3 rust/devices/tests/contracts.py --rust-anything /path/to/rust-anything
python3 rust/devices/tests/verify.py
python3 rust/devices/tests/windows_inventory.py --calibre-debug /path/to/Windows/calibre-debug.exe --wine /path/to/wine
python3 rust/devices/tests/kindle.py
python3 rust/devices/tests/apnx.py
python3 rust/devices/tests/mounted_removal.py
python3 rust/devices/tests/kobo_removal.py
python3 rust/devices/tests/wireless_launch.py --epub --stock-fields
python3 rust/devices/tests/kobo.py
python3 rust/devices/tests/kobo_shelves.py
python3 rust/devices/tests/legacy_covers.py
python3 rust/devices/tests/sony.py
```

The Rust Anything fixture records the original driver's built-in class order, SmartDevice format list and default upload path on main storage and both card slots. The registry generator reads actual built-in class metadata and writes the bundled JSON. The independent comparison invokes the original upload-path code for every registered mass-storage profile on its target platform. A declared card path describes the original driver contract and does not imply that physical hardware has a card slot. The folder fixture also checks default filename, book metadata, exact contents, retry, cache reopen, exclusion of an installed external driver and the Linux USB descriptor parser. The earlier upstream Qt wireless implementation and its independent reader remain available as an oracle in `tests/wireless.py`.
