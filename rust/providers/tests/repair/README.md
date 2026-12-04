# Retailer records for Ebook Metadata Repair

Rust Anything compared the Rust edition lookup with `stores.py` from the public Ebook Metadata Repair repository at commit `b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d`. The comparison verifies source hashes before importing the original code into calibre 9.20 and uses isolated settings. All 19 recordings matched. [Original source](https://github.com/therealparmesh/calibre-plugins/blob/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair/plugin/stores.py) · [Recorded outputs](recordings/)

| Source | Independent comparison |
| --- | --- |
| Google Books | The keyed API accepts a matching ISBN only when the record identifies an ebook. The public Atom feed requires matching identifiers and a Google Play Books purchase link. Tests rejected another ISBN, mixed editions and a foreign purchase URL. A 403 or 429 pauses further keyed calls for that batch and uses the unkeyed feed. The comparison includes request order, exact URL and the presence of the API key header. |
| Barnes & Noble | Tests matched the ebook variant by SKU and format, recovered contributors, publisher, date and series from the matching product data, and rejected fields from a print product or a different EAN. A 404 returns no edition. Rate limits and a 503 with Retry-After prevent another request to the same origin in the batch. |
| Amazon Kindle | Both parsers received identical detail HTML. They accepted matching Kindle binding, ASIN, ISBN and contributors and rejected a print binding, a conflicting ASIN or another ISBN. An additional Rust transport test checks the digital-text search, three-detail limit, result cache and immediate batch pause after a challenge. The original uses a browser worker for transport, so the byte comparison applies to the extracted records. |

As a separate check, both implementations parsed the same HTTP 200 response previously received from the public NOOK page for ebook ISBN 9781429957489. The serialized records matched, including *The Christmas Shoes: A Novel*, Donna VanLiere, St. Martin’s Publishing Group, publication date 2008-05-27 and the selected edition cover. [Public product page](https://www.barnesandnoble.com/w/the-christmas-shoes-donna-vanliere/1129822496?ean=9781429957489)

Comparisons capture the original application’s outgoing requests and response handling using saved HTTP responses. They establish compatibility for these cases, without measuring current retailer availability or quotas.

```sh
CALIBRE_BIN_DIR=/path/to/calibre/bin \
REPAIR_REFERENCE_DIR=/path/to/calibre-plugins/ebook-metadata-repair/plugin \
RUST_ANYTHING=/path/to/rust-anything \
sh rust/providers/tests/repair/check.sh
```
