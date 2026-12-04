# Reader support

Rune runs its own Rust wireless server, mounted-reader transfers and MTP sessions. Open **Devices** from the library. Wireless discovery and USB enumeration start when selected. The reader must support calibre's SmartDevice protocol for a wireless connection. An OPDS library uses a different protocol.

## Compatibility matrix

| Connection or model | Available in Rune | Evidence and remaining requirements |
| --- | --- | --- |
| Wireless SmartDevice | IPv4 manual connection, optional password, Bonjour and UDP discovery, library identity, negotiated formats, book list and metadata cache, cover thumbnails, streamed transfers in both directions, library import, refresh, delete, eject and reconnect | Independent loopback peer, separate Bonjour browser, and scripted Rune UI. Mobile apps, Wi-Fi multicast routing, firewalls, reader-specific sync metadata and custom columns still require verification. The path-based metadata cache lasts for the active listener. |
| Local folder | Choose a folder, browse books, send a library format, save a file or import it into the library | Compared with the original folder driver on a disposable library. Supports format preference order, subdirectories and common save-template fields. Outgoing EPUB and KEPUB copies receive current library metadata and artwork. Advanced templates, plugboards and embedding edited fields in other book formats remain incomplete. |
| USB mass storage | Detect matching USB descriptors and use the mounted main storage or card. On Linux the native code associates a mount with the exact USB ancestor through mountinfo and block-device sysfs. An unambiguous match with a known storage marker opens automatically. Native profiles use the model's format order, destination directories, scan directories, filename rules and metadata cache | The inventory records 102 mass-storage profiles. Stock default upload paths match for all 102 profiles on all three named storage slots (306 fixture comparisons). macOS and Windows require manual volume selection. Hardware ejection, some vendor-specific probes, firmware variants and physical devices need verification. Multiple matches require selection. |
| Kindle 2 family, DX and Fire on mounted USB | MOBI/AZW and unencrypted KFX cover identification, cover cache and restore on the Kindle 2 family, default fast APNX generation, newer-model sidecar placement, collection display, AZW3/KFX listing, and exclusion of assets inside .sdr folders | A generated MOBI matched the original APNX header and every page offset after normalizing its random GUID. The thumbnail name matched stock. Reopening restored the missing cover. Alternate page-map methods and custom-column overrides remain incomplete. The DX and Fire drivers intentionally omit cover uploads. |
| Kobo and KoboTouch | Read downloaded main-store titles and shelves from KoboReader.sqlite. Add an indexed sideloaded book to existing or new user shelves, remove a named membership, or apply the configured collection columns to that book. For SD shelf edits, select the reader’s main database volume. Send a book to the selected main storage or SD card, list sideloaded files, save and import them. Recognize .kepub.epub filenames and Kobo filename rules. KoboTouch uses native EPUB-to-KEPUB conversion by default. | File delivery preserves the firmware database. The reader indexes new files after disconnect. Shelf edits operate on the selected sideloaded book, honor text/integer booleans across firmware versions, and preserve purchased titles, unrelated shelves and bookmarks. Version and schema checks precede writes. Firmware-specific cover-image caches, other database fields, conditional template evaluation, advanced CSS and some store-content types remain incomplete. |
| Sony PRS-T1 family | Read and update the selected book in Sony_Reader/database/books.db, preserve existing rows and reading positions, add collection memberships, write cover thumbnails, and support internal memory and SD-card ID ranges | Disposable main/SD databases passed send, resend, title, cover, shelf and existing-row checks. Full firmware migrations, timezone correction, reordering complete collections, and maintaining unrelated rows remain outside the transfer path. |
| Sony PRS-505 family | Read and update book records and playlists in the firmware XML caches. Preserve existing IDs and unrelated XML. When sending to a card, select both the card and main volume for the shared ID counter. Support optional thumbnail files and cacheExt entries. | A separate stock calibre XMLCache opened the resulting main and card playlists and found the new and pre-existing books. Whole-library playlist rebuilds, complex collection templates, timezone heuristics and physical Sony firmware still need verification. |
| Amazon Kindle over USB MTP | Detect USB vendor 1949, select formats in the original priority order, route to documents, kindle or books, and use device-specific format and folder preferences. Upload MOBI/AZW and unencrypted KFX covers, cache the thumbnails, write the original path-to-cover index, and send default fast MOBI APNX maps into .sdr directories. Reconnecting restores missing or changed-size covers. | On a virtual MTP reader, two sends, download and reconnect succeeded. Original MTP driver hooks independently confirmed the seven preferred formats, destination, MOBI cover, two kinds of KFX identity, thumbnail dimensions, index bytes and APNX header/page offsets. Physical Paperwhite, Colorsoft, Scribe and Windows WPD sessions, encrypted or companion-only KFX metadata, alternate APNX methods, Scribe notebooks and on-device collection handling remain unverified or incomplete. |
| USB MTP | Choose the device, internal storage or removable storage, navigate folders, send, save and import books | Virtual MTP reader transferred a multi-chunk payload byte-for-byte and detected an existing destination. Native USB on macOS/Linux and Windows WPD are used by mtp-rs. Permissions, real WPD sessions, custom MTP collection handling, non-Kindle model defaults and physical readers need verification. |
| Bookeen Cybook/Orizon/Muse/Diva, original NOOK, WebOS, Alex, Pandigital/PD Novel Kobo and Acer LumiRead | Write each model’s native thumbnail format at its expected path | Compared the ten real driver hooks on an isolated library. Paths and dimensions matched, including both WebOS sizes. Bookeen packed 2-bit and 4-bit payloads matched byte-for-byte for the test image. Synthesized covers for absent library artwork can differ visually. |

Mounted storage, MTP and Wi-Fi each send a temporary copy of an EPUB or KEPUB. Current catalogue fields and artwork are embedded through the shared EPUB editor. Signed EPUBs retain their original bytes. Other book payloads carry their original embedded metadata. Wireless readers also receive a separate structured metadata record and negotiated thumbnail.

The clean calibre 9.20.0 macOS registry contains 105 built-in registrations. Each row in [the inventory](data/drivers.json) includes its reported platforms, class name, raw USB IDs, and the hooks that differ from the base mass-storage driver. The same platform filter reports 104 on Windows. Manufacturer model names and firmware variants are more numerous than the class registrations. The inventory does not load external add-ons.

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

### Compare with the original

Set `CALIBRE_BIN_DIR` to a pinned calibre 9.20.0 binary directory for reference tests. These programs create isolated configurations, device folders and libraries.

```sh
python3 rust/devices/tests/contracts.py --rust-anything /path/to/rust-anything
python3 rust/devices/tests/verify.py
python3 rust/devices/tests/kindle.py
python3 rust/devices/tests/kobo.py
python3 rust/devices/tests/kobo_shelves.py
python3 rust/devices/tests/legacy_covers.py
python3 rust/devices/tests/sony.py
```

The Rust Anything fixture records the original driver's built-in class order, SmartDevice format list and default upload path on main storage and both card slots. The registry generator reads actual built-in class metadata and writes the bundled JSON. The independent comparison invokes the original upload-path code for all 102 registrations with USB mass-storage profiles. A declared card path describes the original driver contract and does not imply that physical hardware has a card slot. The folder fixture also checks default filename, book metadata, exact contents, retry, cache reopen, exclusion of an installed external driver and the Linux USB descriptor parser. The earlier upstream Qt wireless implementation and its independent reader remain available as an oracle in `tests/wireless.py`.
