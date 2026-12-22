# Metadata and Cover Sources

`bindery-providers` handles online bibliographic lookups, cover downloads, edition merging, and rate-limit caching natively in Rust over HTTPS (`ureq` + `rustls`).

> Bookstore search and price comparison ("Get Books") are intentionally outside Bindery's scope.

## Supported Sources

| Source | Capabilities |
| --- | --- |
| **Amazon** *(15 regional markets)* | Metadata lookup by Amazon ID, ASIN, optional `MOBI-ASIN`, or title/author search; cover lookup backed by a shared SQLite ISBN-to-ASIN and ASIN-to-cover cache. |
| **Google Books** | Direct Atom lookup by Google ID, feed lookup by ISBN, and site-restricted fallback search; zoom-level thumbnail selection that filters out dummy placeholders. |
| **Google Images** | Optional cover search honoring configured size limits and early refusal handling (returns the first valid decodable image). |
| **Open Library** | Default cover source fetching large covers by ISBN, ranked alongside Amazon by configured priority and dimensions. |
| **Kindle High-Resolution Covers** | Searches US/regional ASINs and Goodreads editions to rank and present selectable high-resolution covers inside Bindery's metadata editor. |
| **Barnes & Noble (NOOK)** | Direct `nook:PRODUCT_URL` metadata lookup (publisher, date, description, ISBN, and optional cover) plus edition-repair lookups. |
| **Edelweiss** | Explicit SKU lookup (when enabled in Calibre's source config) for bibliographic metadata and cached covers. |
| **Metadata Repair** | Shares Google Books zoom/placeholder filtering, the Kindle high-resolution image cache, and NOOK parsing with the editor. Automatic repair requires edition evidence; other editions can be browsed manually in the editor. |

## Edition Merging and Rate Limiting

- **Multi-edition grouping:** Matches Calibre 9.20.0's identification merger—grouping candidates by exact ISBN and case-insensitive title/author order, applying per-source field exclusions and global merge options (tag limits, author inversion, comment appending, field mappings). When multiple editions match, Bindery lets you choose one before downloading its cover.
- **Rate limiting:** HTTP `403`, `429`, `503`, CAPTCHA, or verification redirects stop the active provider immediately. `Retry-After` deadlines persist across processes in SQLite by origin, web search pacing reserves 2-second slots per engine, and the metadata editor caches identical queries for 2 minutes.
- **Shared configuration:** Reads existing source enable/disable choices, Amazon region, `MOBI-ASIN` preference, and cover priorities from the Bindery or Calibre configuration directory.
