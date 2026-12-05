# Ebook Metadata Repair

`calibre-repair` brings edition-verified bibliographic cleanup into **Library tools → Repair ebook metadata**, faithfully porting [therealparmesh/calibre-plugins (`ebook-metadata-repair`)](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair) to native Rust.

---

## How It Works

1. Open **Library tools → Repair ebook metadata** and choose either the **Selected book** or **Current search results**.
2. Choose a repair mode:
   - **Merge (default):** Updates verified bibliographic fields while keeping your personal tags, comments, ratings, and unrelated identifiers.
   - **Wipe & rebuild:** Replaces verified bibliographic fields and clears personal tags/comments for verified books. When all stores respond completely, unresolved publisher, date, language, and series fields can also be cleared.
3. Click **Preview repairs** to inspect proposed field changes, current vs. suggested cover art, and any store notes across books (**Previous book** / **Next book**).
4. Click **Apply** to save the reviewed changes.

---

## Evidence, Covers & Safety

- **Identifier extraction:** Scans EPUB and KEPUB copyright pages for explicitly labelled ebook ISBNs, reads embedded identifiers from MOBI/AZW/AZW3 files, and checks identifiers stored in the library.
- **Multi-store verification:** Cross-checks editions across Google Books, Amazon Kindle, and Barnes & Noble (falling back to a Kindle ASIN when ISBN evidence allows). Ambiguous or conflicting editions are skipped rather than guessed.
- **Smart artwork comparison:** Compares covers by image content, dimensions, and edge detail. High-quality matching covers stay untouched; differing covers require strong edition evidence before proposing a replacement.
- **Non-destructive & concurrency-safe:** Original ebook files on disk are never altered. Before saving, Rune verifies the book hasn't changed since the preview was generated—if it was edited elsewhere, it asks for a fresh preview.
- **Optional Google Books API key:** Click **Repair settings** to save, replace, or clear a Google Books API key (masked during entry and shared with the original plugin's settings file).

---

## Verification

Run the native unit and library integration tests:

```sh
cargo test --locked --manifest-path rust/repair/Cargo.toml
cargo test --locked --manifest-path rust/desktop/Cargo.toml review_discard_page_and_apply_from_rune
```

Replay all 39 field and artwork oracle cases against the reference plugin in calibre 9.20:

```sh
cargo build --locked --manifest-path rust/repair/Cargo.toml --example replay
python3 rust/repair/tests/oracle.py \
  /path/to/calibre/bin \
  /path/to/calibre-plugins \
  /path/to/rust-anything \
  rust/repair/target/debug/examples/replay
```
