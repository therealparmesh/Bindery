# Metadata and Cover Sources

`bindery-providers` provides Bindery's pure-Rust (`#![forbid(unsafe_code)]`) HTTPS client layer (`ureq` + `rustls`) for two workflows: interactive online lookups in the **Metadata Editor** and 4-store edition verification in **Ebook Metadata Repair**.

> [!NOTE]
> Bookstore search and price comparison ("Get Books") are intentionally out of scope.

---

## Metadata Editor Sources

Choose your Amazon marketplace in **Library tools → Preferences → Metadata download**. Expand **Download sources** to change which services Bindery uses for lookups. Metadata repair uses its own store list and shares your Amazon region.

| Source | Default | Capabilities |
| --- | --- | --- |
| **Amazon** *(15 regional markets)* | Enabled | Lookup by Amazon ID, ASIN, optional `MOBI-ASIN`, or title/author search across `com`, `uk`, `de`, `fr`, `ca`, `jp`, `it`, `es`, `in`, `au`, `br`, `nl`, `cn`, `mx`, and `se`; cover lookup backed by a shared SQLite ISBN→ASIN and ASIN→cover cache. |
| **Google Books** | Enabled | Direct Atom lookup by Google ID, feed lookup by ISBN, and site-restricted fallback search; zoom-level thumbnail selection that filters out known Google dummy placeholders. |
| **Open Library** | Enabled | ISBN cover lookup ranked alongside Amazon and Google by configured priority and pixel dimensions. |
| **Kindle High-Resolution Covers** | Enabled | Searches regional/US ASINs and Goodreads editions to present ranked, selectable high-resolution covers (`ec2.images-amazon.com`) with 24-hour SQLite caching. |
| **Google Images** | Opt-in | Optional cover search honoring configured size limits with early refusal handling (returns the first valid decodable image). |
| **Edelweiss** | Opt-in | Direct SKU lookup (`edelweiss:<sku>`) for bibliographic metadata and cached cover art. |
| **Barnes & Noble (NOOK)** | Direct URL | Direct `nook:<PRODUCT_URL>` lookup for ebook metadata (title, authors, publisher, date, description, ISBN) and cover art. |

---

## 4-Store Metadata Repair Backends

`bindery-providers::repair` powers [Ebook Metadata Repair](../repair/README.md) with strict HTTPS-only edition lookups across four ebook stores, sharing Google Books placeholder filtering, the Kindle hi-res cover cache, and Barnes & Noble JSON-LD parsing:

| Store | Lookup Mechanism |
| --- | --- |
| **Apple Books** | Queries the iTunes Lookup API by ISBN (filtered to `kind == "ebook"`), verifies `Book` JSON-LD metadata on `books.apple.com`, and requests upscaled artwork (`1400x1400bb` / `600x600bb`). |
| **Google Books** | Uses the Google Books v1 API (`filter=ebooks`, `X-Goog-Api-Key` header) when an optional API key is configured, falling back automatically to public Atom feeds; strips distributor `+ ORM` publisher suffixes. |
| **Amazon Kindle** | Queries your configured regional Amazon storefront (`metadata_sources/Amazon.com.json`) by ISBN or Kindle ASIN, extracting ebook edition details, series/number metadata, and hi-res covers. |
| **Barnes & Noble** | Queries `barnesandnoble.com` by ISBN/EAN and extracts ebook variant metadata from embedded product data and JSON-LD. |

All repair network calls enforce an HTTPS-only trusted domain allowlist (no custom ports, bounded response sizes, manual redirect validation) and a per-batch 128-entry LRU cache.

---

## Edition Merging, Rate Limiting & Configuration

- **Multi-edition merging:** Matches Calibre 9.21.0's identification merger—grouping candidates by exact ISBN and normalized title/author order, honoring per-source field exclusions and global merge rules (tag limits, author inversion, comment appending, field mappings). When multiple editions match in the editor, Bindery lets you pick one before downloading its cover.
- **Rate limits & challenge handling:** HTTP `403`, `429`, `503`, CAPTCHA pages, or verification/sign-in redirects (`/sorry/`, `/ap/`, `consent.google.com`) stop querying that provider immediately. `Retry-After` deadlines persist across runs in SQLite (`retailer-retry-after.sqlite`), web search pacing reserves 2-second slots per engine, and the metadata editor caches identical queries for 2 minutes.
- **Shared configuration & caches:** Reads and writes Calibre-compatible preference files (`customize.py.json`, `metadata_sources/Amazon.com.json`, and `plugins/ebook_metadata_repair.json` with owner-only `0600` permissions on Unix). Honors `BINDERY_CONFIG_DIRECTORY` / `CALIBRE_CONFIG_DIRECTORY` and `BINDERY_CACHE_DIRECTORY` / `CALIBRE_CACHE_DIRECTORY`.

---

## Testing

```sh
cargo test --locked --manifest-path rust/providers/Cargo.toml
```
