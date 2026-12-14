# Ebook Metadata Repair

`bindery-repair` brings edition-verified bibliographic cleanup into **Library tools → Maintenance & integrity → Repair ebook metadata**, porting [therealparmesh/calibre-plugins (`ebook-metadata-repair`)](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair) to native Rust.

## How It Works

1. Open **Library tools → Maintenance & integrity → Repair ebook metadata** and choose **Selected book**, **Checked books**, or **Current search results**.
2. Choose a repair mode:
   - **Merge (default):** Updates verified bibliographic fields while keeping your personal tags, comments, ratings, and unrelated identifiers.
   - **Wipe & rebuild:** Replaces verified bibliographic fields and clears personal tags/comments for verified books. When all stores respond completely, unresolved publisher, date, language, and series fields can also be cleared.
3. Click **Preview repairs** to inspect proposed field changes, current vs. suggested cover art, and any store notes across books (**Previous book** / **Next book**).
4. Click **Apply** to save the reviewed changes.

## Evidence, Covers & Safety

- Bindery checks library identifiers and each attached format. EPUB and KEPUB also get a copyright-page scan for explicitly labelled ebook ISBNs. Beyond EPUB, KEPUB, AZW3, AZW and MOBI, a file contributes evidence only when its metadata reader finds a valid ISBN or ASIN. This includes PDF, KFX, FB2, FBZ, DOCX, ODT and RTF. RTF requires explicitly labelled ISBN or ASIN keywords.
- **Multi-store verification:** Cross-checks editions across Google Books, Amazon Kindle, and Barnes & Noble (falling back to a Kindle ASIN when ISBN evidence allows). Ambiguous or conflicting editions are skipped rather than guessed.
- Bindery keeps high-quality matching covers. Among verified candidates with matching artwork, it compares quality, pixel count and edge detail before using store preference to break ties. If the artwork differs, repair requires corroboration before suggesting a replacement.
- **Non-destructive & concurrency-safe:** Original ebook files on disk are never altered. Before saving, Bindery verifies the book hasn't changed since the preview was generated—if it was edited elsewhere, it asks for a fresh preview.
- **Optional Google Books API key:** Click **Repair settings** to save, replace, or clear a Google Books API key (masked during entry and shared with the original plugin's settings file).

## Testing

```sh
cargo test --locked --manifest-path rust/repair/Cargo.toml
cargo test --locked --manifest-path rust/desktop/Cargo.toml review_discard_page_and_apply_from_rune
```
