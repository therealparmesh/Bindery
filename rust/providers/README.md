# Metadata & Cover Providers

`bindery-providers` handles online bibliographic lookups, cover downloads, edition merging, and rate-limit caching natively in Rust over HTTPS (`ureq` + `rustls`).

> **Scope note:** Bookstores ("Get Books" store search and price comparison) is intentionally excluded from Bindery.

## Supported Sources

| Source | Capabilities |
| --- | --- |
| **Amazon** *(15 regional markets)* | Metadata lookup by Amazon ID, ASIN, optional `MOBI-ASIN`, or title/author search; cover lookup backed by a shared SQLite ISBN→ASIN and ASIN→cover cache. |
| **Google Books** | Direct Atom lookup by Google ID, feed lookup by ISBN, and site-restricted fallback search; zoom-level thumbnail selection that rejects known dummy placeholders. |
| **Google Images** | Optional cover-image search honoring configured size limits, candidate counts, best-cover selection, and early refusal handling. |
| **Open Library** | Default cover source fetching large covers by ISBN, ranked alongside Amazon by configured priority and dimensions. |
| **Kindle High-Resolution Covers** | Searches US/regional ASINs and Goodreads editions to rank and present selectable high-resolution edition covers directly inside Bindery's metadata editor. |
| **Barnes & Noble (NOOK)** | Direct `nook:PRODUCT_URL` metadata lookup (publisher, date, description, ISBN, and optional cover) plus edition-repair lookups. |
| **Edelweiss** | Explicit SKU lookup (when enabled in calibre's source config) for bibliographic metadata and cached covers. |
| **Ebook Metadata Repair stores** | Repair shares Google Books zoom selection and placeholder filtering, the Kindle high-resolution image cache, and NOOK ebook and image parsing with the editor. Automatic repair requires edition evidence. You can browse other editions manually in the editor. |

## Edition Merging & Network Policy

- **Multi-edition grouping:** Matches calibre 9.20's identification merger—grouping candidates by exact ISBN and case-insensitive title/author order, applying per-source field exclusions and global merge options (tag limits, author inversion, comment appending, field mappings). When several editions match, Bindery lets you pick the edition before downloading its cover.
- **Respectful rate limiting:** Recognized HTTP `403`, `429`, `503`, CAPTCHA, or verification redirects stop the active provider immediately. `Retry-After` deadlines (date or delta) persist across processes in SQLite by origin, web search pacing reserves 2-second slots per engine, and Bindery's metadata editor caches identical queries for 2 minutes.
- **Shared configuration:** Automatically reads your existing source enable/disable choices, Amazon region, `MOBI-ASIN` preference, and cover priorities from the Bindery or calibre configuration directory.
