# Ebook Metadata Repair

In the Rune desktop, choose **Library tools → Repair ebook metadata**. Choose the selected book or the books matching the current library search. **Preview repairs** shows the proposed changes, the current and suggested cover when a replacement is available, and any sources that could not verify the edition. Review each book using **Next book** and **Previous book**. **Apply** saves the reviewed changes.

**Merge** updates verified bibliographic fields and keeps personal comments, tags, ratings and unrelated identifiers. **Wipe and rebuild** also clears those personal fields for verified books. A complete lookup permits clearing unresolved publisher, publication date, language and series fields. Ambiguous editions are skipped.

**Repair settings** lets you add, replace or clear an optional Google Books API key. The field masks typed characters and opens empty even when a key is already saved. The setting is shared with the original plugin.

The command line accepts multiple book IDs and previews changes by default.

```sh
calibre-cli calibre-repair --with-library "/path/to/Calibre Library" 12 17
calibre-cli calibre-repair --with-library "/path/to/Calibre Library" --mode wipe --apply 12 17
```

The repair checks EPUB and KEPUB copyright pages for explicitly labelled ebook ISBNs. It also reads embedded identifiers in MOBI, AZW and AZW3 and identifiers stored in the library. It verifies the edition with Google Books, Amazon Kindle and Barnes & Noble, using a Kindle ASIN when the ISBN evidence allows a fallback. Live results depend on the retailers and their rate limits. The preview reports unavailable and conflicting listings.

Artwork is compared by image content, dimensions and edge detail. A good matching library cover stays in place. Differing artwork requires supporting evidence before it replaces an existing cover. Saving a repair updates the catalogue, its backup metadata and any chosen library cover. Renamed ebook files retain their original bytes. The writer checks each reviewed book again before saving. A changed entry, attachment or cover requires a new preview.

## Reproduce the comparison

The reference is Parmesh's Ebook Metadata Repair 1.0.0 at [calibre-plugins revision b6dcde5](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair), run with stock calibre 9.20.0. The native comparison uses 26 edition and field scenarios and 13 cover choices. Both implementations receive the same recorded retailer records and the same artwork produced by the original plugin's test helpers. The original plugin's own suite also ran 37 tests.

Run from the Calibre Rune repository root. The final command needs the original calibre binary directory, the personal plugins checkout and the Rust Anything executable. It creates a disposable calibre settings directory.

```sh
cargo test --locked --manifest-path rust/repair/Cargo.toml
cargo test --locked --manifest-path rust/desktop/Cargo.toml review_discard_page_and_apply_from_rune
cargo build --locked --manifest-path rust/repair/Cargo.toml --example replay
python3 rust/repair/tests/oracle.py /path/to/calibre/bin /path/to/calibre-plugins /path/to/rust-anything rust/repair/target/debug/examples/replay
```

Add `--proof-dir NEW_DIRECTORY` to keep the original outputs and the replay report. The catalogue tests create temporary libraries to check saved fields, covers, repeated repairs, stale previews and unchanged EPUB contents.

All 39 field and artwork comparisons matched the reference. The Rune interaction test exercised mode selection, navigation between two book results, decoding the proposed artwork, discarding a draft, and applying a fresh preview. A further nine author-sort examples matched stock calibre, covering corporate names, honorifics, bracketed roles, suffixes and existing comma order. The checked-in original responses are in [tests/reference.json](tests/reference.json).

A live check on 4 December 2026 saved the verified edition of *Bitcoin Age* (ISBN 9781736110591) into a disposable library. The CLI applied title, author, publisher, ebook date, language, identifiers and a replacement cover. Google Books returned no exact match. Amazon Kindle and Barnes & Noble supplied different days, which the preview reported before applying the higher-ranked Kindle date. Comparing the EPUB before and after the repair showed identical bytes.
