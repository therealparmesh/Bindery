# Ebook Metadata Repair

`bindery-repair` brings edition-verified bibliographic cleanup into **Library tools** under **Maintenance & integrity** (**Repair ebook metadata**). It is a native Rust port of [therealparmesh/calibre-plugins (`ebook-metadata-repair`)](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair).

## Workflow

1. Open **Library tools**, go to **Maintenance & integrity**, and choose **Repair ebook metadata**.
2. Select a scope: **Selected book** (or **Current book** / **Checked (N)** when books are checked) or **Matching books**.
3. Choose a mode:
   - **Merge (default):** Updates verified bibliographic fields while keeping personal tags, comments, ratings, and unrelated identifiers.
   - **Wipe and rebuild:** Replaces verified bibliographic fields and clears personal tags, comments, ratings, and unrelated identifiers on verified books. When all stores respond completely, unresolved publisher, date, language, and series fields can also be cleared.
4. Click **Preview repairs** to review proposed field changes, current vs. suggested covers, and store notes (**Previous book** / **Next book**).
5. Click **Save N repair(s)** to apply the reviewed changes.

## Evidence, Covers, and Safety

- **Identifier extraction:** Checks library identifiers and attached formats. EPUB and KEPUB files also undergo a copyright-page scan for ebook-labelled and unlabelled ISBNs (ignoring non-ISBN labels such as LCCN, ISSN, and OCLC) as well as OPF ISBNs and ASINs (including `urn:asin:` prefixes). Formats beyond EPUB, KEPUB, AZW3, AZW, and MOBI (PDF, KFX, FB2, FBZ, DOCX, ODT, RTF) contribute evidence only when their metadata reader finds a valid ISBN or ASIN; RTF requires explicit ISBN or ASIN labels.
- **Multi-store verification:** Tests collected candidate ISBNs across Apple Books, Google Books, Amazon Kindle, and Barnes & Noble (filtering for ebook editions, and falling back to candidate Kindle ASINs when no ISBN verifies, confirming any linked ISBN across Apple Books, Google Books, and Barnes & Noble). When multiple verified ebook editions match the book's title and authors, Bindery selects the closest-fitting match by ebook label, store confirmation, cross-store corroboration, title/author fit, and metadata completeness. Conflicting editions that do not match the book's title or authors are rejected.
- **Per-field precedence and publication dates:** When verified stores disagree, Bindery applies per-field store precedence — Apple Books → Google Books → Amazon Kindle → Barnes & Noble for title, authors, and language; Apple Books → Amazon Kindle → Barnes & Noble → Google Books for publisher; and Amazon Kindle → Barnes & Noble → Google Books → Apple Books for series and series number. For publication dates, Bindery picks the earliest valid full `YYYY-MM-DD` date across stores (breaking ties by store order, rejecting invalid or conflicting dates, and falling back to partial-date refinement when no store provides a full date).
- **Cover selection:** Keeps high-quality matching covers. Among verified candidates with matching artwork, Bindery compares quality, pixel count, and edge detail before using store preference to break ties. Different artwork requires corroboration before suggesting a replacement.
- **Non-destructive and concurrency-safe:** Original ebook files on disk are never altered. Before saving, Bindery checks that the book has not been modified since the preview was generated and asks for a fresh preview if it changed.
- **Google Books API key:** Optional. Use **Repair settings…** to save, replace, or clear a key (masked during entry and shared with the original plugin's settings file).
- **Local decision model:** Optional. Bindery can download a small pure-Rust local decision model (`OnePass Qwen3 0.6B (Q4_K_M)`, ~408 MB, SHA-256 verified) to break ties when verified stores disagree on `title` or `publisher`, or to reject promotional store subtitles appended to an existing clean title. Its pick is applied only when confidence is at least 80%; otherwise Bindery falls back to deterministic per-field store precedence. Once installed, you can switch between **Deterministic rules** and **Local model** on the Repair screen. When not installed, repair runs purely deterministically with no model download. Downloaded model files are cached under `~/Library/Caches/bindery/models` (macOS), `~/.cache/bindery/models` or `$XDG_CACHE_HOME/bindery/models` (Linux), or `%LOCALAPPDATA%\bindery\models` (Windows), overridable via `BINDERY_MODEL_DIR`; removing the model deletes its folder and prunes `models/` if empty.

## Testing

```sh
cargo test --locked --manifest-path rust/repair/Cargo.toml
cargo test --locked --manifest-path rust/desktop/Cargo.toml review_discard_page_and_apply_from_rune
```
