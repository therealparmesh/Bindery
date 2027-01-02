# Security Policy

## Reporting a Vulnerability

Please report security issues privately through [GitHub Private Security Advisories](https://github.com/therealparmesh/Bindery/security/advisories/new) rather than opening a public issue.

Include the affected platform and build/commit, steps to reproduce (or a minimal sample input), and the security impact. Security fixes land on `main` and ship in the next release build.

---

## Security & Privacy Posture

### Local-First & Zero DRM Removal

- **No telemetry, analytics, or accounts:** Bindery never phones home or transmits library data in the background.
- **Explicit network actions only:** Network traffic occurs solely when you invoke online metadata/cover downloads, run Metadata Repair, download the optional local decision model, or start a LAN e-reader transfer.
- **Zero DRM-removal code:** Bindery contains no DRM-circumvention or decryption code. Encrypted or DRM-protected EPUB (`META-INF/encryption.xml`), KFX (`DRMION` / `bcDRMScheme != 0`), and Kindle (`AZW4` / `BOOKMOBI`) files are refused for conversion and full-text extraction and left untouched on disk. Signed EPUBs (`META-INF/signatures.xml`) are also left untouched by metadata writers.

### Memory Safety & Build Purity

- **`#![forbid(unsafe_code)]`** is enforced across all 8 workspace crates: `bindery` (desktop), `bindery-shared`, `bindery-catalogue`, `bindery-formats`, `bindery-providers`, `bindery-repair`, `bindery-devices`, and `bindery-packager`.
- **Minimal isolated OS FFI:** Platform `unsafe` FFI bindings are restricted to two small USB volume-matching helper crates (`rust/devices/src/mounts/mac` for macOS IOKit/`getfsstat` and `rust/devices/src/mounts/win32` for Windows SetupAPI/Win32) plus the vendored `mtp-rs` dependency.
- **CI purity checks:** [`.github/workflows/ci.yml`](.github/workflows/ci.yml) enforces zero tracked Python files and zero `#[allow(...)]` / `#![allow(...)]` lint suppressions outside `vendor/`.

---

## Technical Safeguards

### Network, SSRF & Redirect Protections

- **Public-host validation:** Outbound web and model clients (`public_web_url` and `public_https_url`) reject embedded credentials, bare IP literals, single-label hostnames, and `.local` / `.localhost` domains.
- **Manual redirect enforcement:** HTTP clients disable automatic redirect following (`max_redirects(0)`) and inspect every redirect hop—enforcing hop caps, rejecting `https://` to `http://` downgrades, blocking form-submission redirects on `307`/`308`, and enforcing per-service domain scopes (such as Goodreads and Barnes & Noble NOOK routes).
- **Strict store allowlist in Metadata Repair:** `bindery-providers::repair` restricts all store queries, detail fetches, and cover downloads to an HTTPS-only allowlist of public store and CDN domains (Apple Books / `mzstatic.com`, Google Books / `googleusercontent.com`, Amazon regional stores / image CDNs, Barnes & Noble / Shopify) with no custom ports and bounded response sizes.
- **Rate-limit & challenge halts:** Providers immediately stop querying a host on HTTP `403`, `429`, `503`, or sign-in/CAPTCHA redirects (`/sorry/`, `/ap/`, `consent.google.com`) and honor persisted `Retry-After` cooldowns.

### Download & Supply-Chain Integrity

- **Optional local repair model (`OnePass Qwen3 0.6B`):** Downloads only over HTTPS from validated public hosts, streams into temporary `.part` files with exact byte-size limits, verifies pinned SHA-256 digests on both download and every subsequent load before parsing GGUF weights or `tokenizer.json`, and strips chat-template control tokens (`<|im_start|>`, `<|im_end|>`, `<|endoftext|>`) from untrusted store metadata prior to inference.
- **Release & CI verification:** GitHub Releases publish `SHA256SUMS.txt` alongside all platform archives, and [`.github/workflows/compatibility.yml`](.github/workflows/compatibility.yml) verifies stock Calibre test archives against pinned SHA-512 digests before extraction.

### Filesystem & Path-Boundary Guarantees

- **Library containment:** Catalogue operations canonicalize paths and enforce library-root containment (`path_inside`), reject symlinks when emptying `.caltrash` or opening managed files, require export and catalogue destinations to lie outside the library root, and verify OEB `content.opf` manifests before replacing an existing OEB export folder.
- **Safe atomic writes:** Library edits, metadata updates, preference writes, format conversions, and cover updates write to sibling temporary files (`NamedTempFile`), call `sync_all()`, and persist atomically—checking file freshness where concurrent edits could race.
- **Device filesystem safety:** Mounted reader operations guard against Windows/FAT32 reserved device names (`CON`, `PRN`, `AUX`, `NUL`, etc.), enforce transport path-length budgets, reject symlinks before accessing Kobo (`KoboReader.sqlite`) or Sony (`books.db`) firmware databases, and require matching book UUIDs before overwriting an existing reader book.

### Local Network Transfers, Secrets & Diagnostics

- **Wireless SmartDevice:** Supports challenge-response password authentication (recommended on shared networks) and locks out any remote IP address after 5 failed handshakes until wireless sharing is restarted.
- **XTEINK X4 PC Transfer:** Connects directly over LAN with proxies and redirects disabled, validates hostnames and folder paths, verifies reader identity before every operation, caps control responses at 4 MiB, and verifies every uploaded book by reading the entire file back and matching its SHA-256 digest.
- **Secrets & logs:** Optional Google Books API keys are written atomically with owner-only permissions (`0600` on Unix) in `plugins/ebook_metadata_repair.json`. Device transfer logs (`BINDERY_DEVICE_LOG` and the in-memory 512-line ring buffer) record metadata-only events and never log wireless passwords, password hashes, API keys, or book contents.
