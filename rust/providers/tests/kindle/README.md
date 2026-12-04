# Kindle high-resolution covers

The Rune edition builds cover lookup directly into the Rust application. The original behaviour comes from Leonardo Brondani Schenkel’s Kindle hi-res covers 0.5.1, released February 4, 2024 under GPLv3. The source inside the published ZIP matches repository commit `0817db20922ecc9ceba781e13dc06aa1906b9b72`. The comparison script verifies the Python source digest before running it. [Official index](https://plugins.calibre-ebook.com/) · [Published ZIP](https://plugins.calibre-ebook.com/286970.zip) · [Original source](https://github.com/lbschenkel/calibre-amazon-hires-covers/tree/0817db20922ecc9ceba781e13dc06aa1906b9b72)

In Rune, choose **Download Kindle covers** in the metadata editor. Where the title has multiple Kindle editions, choose a cover by ASIN and dimensions, then save the book. Configured-source lookup also considers high-resolution Kindle covers. The CLI writes the highest-ranked image when a cover filename is supplied.

```sh
fetch-ebook-metadata --source 'Kindle hi-res covers' \
  --identifier mobi-asin:B0082BAJA0 --cover cover.jpg
```

| Input or policy | Native behaviour |
| --- | --- |
| Existing identifiers | Collects distinct 10-character Kindle ASINs from `asin`, `mobi-asin` and keys starting with `amazon`, including regional keys. Direct lookup requires no Goodreads request. |
| Edition discovery | Tries the explicit Goodreads ID or book link first. Without a match, searches by ISBN or title and first author. Reads the public book’s all-editions link, requests its Kindle editions and deduplicates ASINs. Goodreads searches that redirect to a book reuse the downloaded detail page. |
| Cover bytes | Uses the one image endpoint still enabled in 0.5.1. Candidates retain their edition identity and dimensions. Configured source priority wins first and pixel area breaks ties. Kindle defaults to priority 0, above Amazon’s default 1. Readable edition choices remain available in Rune. |
| Multiple covers | The published code declares a default maximum of two but bypasses it when scheduling downloads. The native default retains all discovered editions and honours an explicitly saved `max_covers` in `metadata_sources/Kindle hi-res covers.json`. |
| Cache and pacing | Positive edition matches and images are reusable for 24 hours in the user’s cache. The image cache keeps up to 64 MiB. Goodreads and the image CDN each have their own two-second pacing schedule. An explicit 429/503 Retry-After applies across processes to that origin. Recognised refusals stop further attempts. |

## Independent verification

Seven Rust Anything cases ran the actual published cover worker inside calibre 9.20. Original and Rust results matched every HTTP URL and every downloaded image byte hash for direct and regional identifiers, duplicate ASINs, Goodreads IDs, ISBNs, title and first author, and empty results. Three edition images in the direct case verify that the original source returns more than two. The comparison uses local response snapshots at the HTTP boundary. It does not establish live retailer availability. [Recorded outputs](recordings/)

The source name and its ordering in CLI help follow the original calibre CLI with 0.5.1 present in the isolated oracle.

The Rust suite separately exercises cache reuse, selected-source restriction, user-assigned priorities, per-origin cooldown, scoped redirects and independent edition selection in the editor. A normal command-line smoke uses a temporary populated cache to verify OPF identifiers and the selected image without network traffic.

```sh
CALIBRE_BIN_DIR=/path/to/calibre/bin \
KINDLE_REFERENCE_ZIP=/path/to/286970.zip \
RUST_ANYTHING=/path/to/rust-anything \
sh rust/providers/tests/kindle/check.sh

python3 rust/providers/tests/kindle/standalone.py /path/to/calibre-cli
```
