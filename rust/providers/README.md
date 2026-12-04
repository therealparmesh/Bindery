# Native book metadata, covers and bookstores

Rune and the standalone `fetch-ebook-metadata` command call this Rust crate directly. HTTPS uses rustls through ureq. XML and HTML parsing, request policy, identifier handling and caches are implemented in Rust. The test adapter under `reference_store.py` runs only when recording new upstream examples.

| Flow | Native behavior verified |
| --- | --- |
| Amazon metadata | Accepts Amazon, ASIN and regional Amazon IDs and the optional MOBI-ASIN preference. Direct ID fetches one regional detail page. Empty detail and listing pages can fall back to ASIN then title/author search. All 14 metadata markets have URL fixtures. Recognized refusals end the current source's lookup. |
| Amazon covers | Stores ISBN-to-ASIN and ASIN-to-cover mappings in SQLite. A cached cover takes one image GET after the inherited one-second pause. |
| Kindle high-resolution covers | Searches stored US or regional ASINs and Goodreads editions, ranks cover candidates and offers individual editions in Rune. Seven independent HTTP recordings match the original 0.5.1 source. [Cover lookup details](tests/kindle/README.md) |
| Kindle stores | Nine country-specific store URLs. The parser filters Kindle editions, deduplicates ASINs, extracts title, author, price, format and cover and constructs a regional detail link. |
| Google Books metadata | A Google ID requests its Atom details directly. An ISBN lookup requests the feed then the matched entry. Empty feeds can use a site-restricted web search. Google Books identification has no registered independent cover worker. |
| Google Books thumbnails and Google Images | Internal thumbnail handling checks zoom 0 before zoom 1 and rejects the known dummy hashes. The separate image-search source supports size, candidate count, best-cover mode and early refusal. It follows the user's enabled-source configuration. |
| Google Books store | A listing search makes one request. User-requested details update cover, formats and price with one more request. |
| Barnes & Noble | A title, author or ISBN searches the retailer’s current featured NOOK collection with one GET. A pasted product link reads the selected ebook edition, author, price and cover from its product page. The website button opens the retailer’s full search. Direct `nook:PRODUCT_URL` metadata lookup reads publisher, date, comments, ISBN and an optional cover. |
| Edelweiss | An explicitly enabled source looks up an existing Edelweiss SKU. The normal flow uses the upstream form POST, a details GET and an optional cached cover GET. Title-only or ISBN-only identification issues zero requests. |
| Open Library | The default cover provider can request a large image by ISBN. Configured cover priority and image dimensions determine the selected cover. |
| Edition repair | Nineteen original-source comparisons verify repair-specific Google, Kindle and NOOK record selection and batch request behaviour. [Repair provider details](tests/repair/README.md) |
| Selection and output | Google-only identification creates zero cover requests. Amazon-only identification and cover work stay on Amazon. A metadata-only CLI lookup never fetches cover images. Text and OPF outputs, repeated identifier/source options, and the request timeout have native checks. |

The default configured identification sources in the reference installation are Google and Amazon. The default cover sources are Amazon and Open Library. Existing source enable/disable settings, Amazon region and MOBI-ASIN opt-in, Google Images options, bookstore result count and cover priorities are read from the calibre configuration directory. Native identification groups candidates first by exact ISBN and then by case-insensitive title and ordered author list. An ISBN without matching title and authors can still unite results from different sources. Conversely, identical title and authors can unite different ISBNs. Unrelated results remain separate. The command line selects the highest-ranked edition. The Rune editor offers a choice when several editions match and fetches its cover after selection.

The merger follows calibre 9.20’s per-source sorting, duplicate and ISBNless filtering, average relevance and field choice. It reads the saved source field exclusions and global options for duplicate retention, shorter tag lists, tag limits, author inversion, text comments and mapping tags, publishers, series and authors. The editor also honors global exclusions and appended comments when applying the selected result. The reference’s retired xISBN lookup stays inactive. Retailer parser coverage, localized formatting, unrestricted Python regular-expression behavior and the original concurrent worker timing are separate from this grouping comparison.

[rust-anything replay inputs and commands](tests/identify_merge.py) exercise the original calibre 9.20 identify workers with local Google/Amazon candidate data. [Recorded original results](recordings/identify-editions.json) contain the full ordered list and fields in each of the 32 cases. Native HTTP tests also exercise identification and cover requests through the real built-in parsers, including a rejected edition’s identifiers and a chosen alternate cover.

A known 403, 429, 503, CAPTCHA or verification redirect ends that provider request. The application sends its own user agent and does not install a browser. An explicit HTTP 429/503 Retry-After deadline is stored by scheme, hostname and port. Date and delta forms work, the longest current deadline wins, and subsequent processes sharing the cache enforce it before making a request. Web search pacing reserves the next two-second interval per engine. The Rune editor and bookstore window cache their previous successful same-query result for two minutes. Buffered in-flight requests and unrelated origins are independent.

## Evidence

Rust Anything 5.1.1 replayed the nine Kindle markets, Google Books and the legacy B&N page against the original calibre 9.20 runtime. Ten of eleven outputs matched byte-for-byte. The sole difference was the absolute B&N fixture cover URL. Stock produced `https:https://img.example/cover.jpg` and the native parser returned the usable `https://img.example/cover.jpg`. The eleven [older recordings](recordings/) were taken with the maintained reference overlay and pass the native test suite.

The Kindle release added five tests to the earlier 25 provider checks. The [reference report](REFERENCE.md) records HTTP contracts, refusal handling and the live NOOK results. The old B&N search returned HTTP 404. The current public featured collection and ebook product page both returned HTTP 200 and were processed by the production parser. Full-store search opens in the browser. Amazon and Google results were exercised with fixtures.

Run from the repository root:

```sh
cargo test --locked --manifest-path rust/providers/Cargo.toml
cargo clippy --locked --manifest-path rust/providers/Cargo.toml --all-targets -- -D warnings
```

To regenerate an independent comparison, set `CALIBRE_BIN_DIR` to the matching 9.20 binary directory and `RUST_ANYTHING` to the Rust Anything 5.1.1 executable, then run `rust/providers/check-recordings.sh`. Add `--write` to update the checked-in outputs only after a successful replay. The comparison makes no network requests.
