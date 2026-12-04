# Native book metadata, covers and bookstores

Rune and the standalone `fetch-ebook-metadata` command call this Rust crate directly. HTTPS uses rustls through ureq. XML and HTML parsing, request policy, identifier handling and caches are implemented in Rust. The test adapter under `reference_store.py` runs only when recording new upstream examples.

| Flow | Native behavior verified |
| --- | --- |
| Amazon metadata | Accepts Amazon, ASIN and regional Amazon IDs and the optional MOBI-ASIN preference. Direct ID fetches one regional detail page. Empty detail and listing pages can fall back to ASIN then title/author search. All 14 metadata markets have URL fixtures. Recognized refusals end the current source's lookup. |
| Amazon covers | Stores ISBN-to-ASIN and ASIN-to-cover mappings in SQLite. A cached cover takes one image GET after the inherited one-second pause. |
| Kindle stores | Nine country-specific store URLs. The parser filters Kindle editions, deduplicates ASINs, extracts title, author, price, format and cover and constructs a regional detail link. |
| Google Books metadata | A Google ID requests its Atom details directly. An ISBN lookup requests the feed then the matched entry. Empty feeds can use a site-restricted web search. Google Books identification has no registered independent cover worker. |
| Google Books thumbnails and Google Images | Internal thumbnail handling checks zoom 0 before zoom 1 and rejects the known dummy hashes. The separate image-search source supports size, candidate count, best-cover mode and early refusal. It follows the user's enabled-source configuration. |
| Google Books store | A listing search makes one request. User-requested details update cover, formats and price with one more request. |
| Barnes & Noble | Retains the NOOK listing parser, percent-encoded search slug, price, cover and validated detail link. A failed legacy listing offers a user-opened search page. The application never issues the handoff request automatically. B&N has no registered identification or independent cover source. |
| Open Library | The default cover provider can request a large image by ISBN. Configured cover priority and image dimensions determine the selected cover. |
| Selection and output | Google-only identification creates zero cover requests. Amazon-only identification and cover work stay on Amazon. A metadata-only CLI lookup never fetches cover images. Text and OPF outputs, repeated identifier/source options, and the request timeout have native checks. |

The default configured identification sources in the reference installation are Google and Amazon. The default cover sources are Amazon and Open Library. Existing source enable/disable settings, Amazon region and MOBI-ASIN opt-in, Google Images options, bookstore result count and cover priorities are read from the calibre configuration directory. Legacy browser-engine selection, arbitrary external sources and the full upstream metadata merging/ranking rule set are outside the native coverage.

A known 403, 429, 503, CAPTCHA or verification redirect ends that provider request. The application sends its own user agent and does not install a browser. An explicit HTTP 429/503 Retry-After deadline is stored by scheme, hostname and port. Date and delta forms work, the longest current deadline wins, and subsequent processes sharing the cache enforce it before making a request. Web search pacing reserves the next two-second interval per engine. The Rune editor and bookstore window cache their previous successful same-query result for two minutes. Buffered in-flight requests and unrelated origins are independent.

## Evidence

Rust Anything 5.1.1 compared the nine Kindle markets, Google Books and B&N through their real upstream listing parsers. All eleven outputs matched native results. Saved [recordings](recordings/) run in the native suite. The [reference report](REFERENCE.md) describes the 22 original behavioural contracts, the tested HTTP routes and current live observations. The B&N legacy search returned HTTP 404 in its controlled live check. Amazon and Google searches were verified through fixtures. No live availability or published requests-per-minute quota is inferred from fixtures.

Run from the repository root:

```sh
cargo test --locked --manifest-path rust/providers/Cargo.toml
cargo clippy --locked --manifest-path rust/providers/Cargo.toml --all-targets -- -D warnings
```

To regenerate an independent comparison, set `CALIBRE_BIN_DIR` to the matching 9.20 binary directory and `RUST_ANYTHING` to the Rust Anything 5.1.1 executable, then run `rust/providers/check-recordings.sh`. Add `--write` to update the checked-in outputs only after a successful replay. The comparison makes no network requests.
