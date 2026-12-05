# Metadata & Cover Providers

`calibre-providers` handles online bibliographic lookups, cover downloads, edition merging, and rate-limit caching natively in Rust over HTTPS (`ureq` + `rustls`).

> **Scope note:** Bookstores ("Get Books" store search and price comparison) is intentionally excluded from Calibre Rune.

---

## Supported Sources

| Source | Capabilities |
| --- | --- |
| **Amazon** *(14 regional markets)* | Metadata lookup by Amazon ID, ASIN, optional `MOBI-ASIN`, or title/author search; cover lookup backed by a shared SQLite ISBN→ASIN and ASIN→cover cache. |
| **Google Books** | Direct Atom lookup by Google ID, feed lookup by ISBN, and site-restricted fallback search; zoom-level thumbnail selection that rejects known dummy placeholders. |
| **Google Images** | Optional cover-image search honoring configured size limits, candidate counts, best-cover selection, and early refusal handling. |
| **Open Library** | Default cover source fetching large covers by ISBN, ranked alongside Amazon by configured priority and dimensions. |
| **Kindle High-Resolution Covers** | Searches US/regional ASINs and Goodreads editions to rank and present selectable high-resolution edition covers directly inside Rune's metadata editor. |
| **Barnes & Noble (NOOK)** | Direct `nook:PRODUCT_URL` metadata lookup (publisher, date, description, ISBN, and optional cover) plus edition-repair lookups. |
| **Edelweiss** | Explicit SKU lookup (when enabled in calibre's source config) for bibliographic metadata and cached covers. |
| **Ebook Metadata Repair stores** | Dedicated Google Books, Amazon Kindle, and Barnes & Noble lookups tailored for `calibre-repair` edition verification. |

---

## Edition Merging & Network Policy

- **Multi-edition grouping:** Matches calibre 9.20's identification merger—grouping candidates by exact ISBN and case-insensitive title/author order, applying per-source field exclusions and global merge options (tag limits, author inversion, comment appending, field mappings). When several editions match, Rune lets you pick the edition before downloading its cover.
- **Respectful rate limiting:** Recognized HTTP `403`, `429`, `503`, CAPTCHA, or verification redirects stop the active provider immediately. `Retry-After` deadlines (date or delta) persist across processes in SQLite by origin, web search pacing reserves 2-second slots per engine, and Rune's metadata editor caches identical queries for 2 minutes.
- **Shared configuration:** Reads your existing source enable/disable choices, Amazon region, `MOBI-ASIN` preference, and cover priorities from the calibre configuration directory.

---

## Verification

Run the native HTTP contract and recording tests:

```sh
cargo test --locked --manifest-path rust/providers/Cargo.toml
```

Replay edition-merge and repair-provider parity suites against stock calibre 9.20:

```sh
python3 rust/providers/tests/identify_merge.py
sh rust/providers/tests/repair/check.sh
```
