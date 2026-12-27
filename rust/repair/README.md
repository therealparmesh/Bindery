# Ebook Metadata Repair

`bindery-repair` brings edition-verified bibliographic cleanup into **Library tools → Maintenance & integrity → Repair ebook metadata…**. It is a pure-Rust (`#![forbid(unsafe_code)]`) port of [therealparmesh/calibre-plugins (`ebook-metadata-repair`)](https://github.com/therealparmesh/calibre-plugins/tree/b6dcde5715f9cee38b7cfad2dcec28e2a0f1d78d/ebook-metadata-repair), extended with Apple Books verification, per-field store precedence, per-book review exclusions, and an optional on-device tie-breaking model.

---

## Workflow

1. Open **Library tools → Maintenance & integrity → Repair ebook metadata…**.
2. Choose a **Scope**: **Selected book** (or **Current book** / **Checked (N)** when books are checked) or **Matching books**.
3. Choose a **Mode**:
   - **Merge (default):** Updates verified bibliographic fields while keeping personal tags, comments, ratings, and unrelated identifiers. Preserves already-clean mixed-case titles when the verified title matches apart from case and ordinary punctuation. A plus sign or hash can change the title, as in *C++ Primer* and *C# Primer*.
   - **Wipe and rebuild:** Replaces verified bibliographic fields and clears personal tags, comments, ratings, and unrelated identifiers on verified books. When all stores respond completely without conflicts, unresolved publisher, publication date, language, and series fields are also cleared.
4. Bindery uses built-in rules by default. If you download the optional model in **Repair settings…**, **Conflict resolution** lets you choose **Built-in rules** or **Local model**.
5. Click **Preview repairs** (live progress with **Cancel lookup**). Review proposed field changes, **Library cover** vs. **Proposed cover**, and store notes using **Previous book** / **Next book**, toggling **Skip this book** / **Include this book** on any book you want to exclude.
6. Click **Save N repair(s)** (or **Wipe and save N repair(s)**) to apply the reviewed updates.

---

## Verification Pipeline

### 1. Identifier Extraction

- Reads library identifiers and attached book formats in priority order: `EPUB` (including `.epub3`), `KEPUB`, `AZW3`, `AZW`, `MOBI` first, then additional formats (`PDF`, `KFX`, `FB2`, `FBZ`, `DOCX`, `ODT`, `RTF`) only when their metadata reader finds a valid ISBN or ASIN.
- Scans EPUB and KEPUB copyright, colophon, imprint, and front-matter pages for ebook-labelled and unlabelled ISBNs (ignoring non-ISBN labels such as `LCCN`, `ISSN`, `OCLC`, and `DOI`) alongside OPF ISBNs and ASINs (including `urn:asin:`, `amazon`, and `mobi-asin`).

### 2. 4-Store Edition Verification

- Queries up to 8 candidate ISBNs (ebook-labelled first, then unlabelled) across **Apple Books**, **Google Books**, **Amazon Kindle** (using your configured regional Amazon storefront), and **Barnes & Noble**.
- Falls back to up to 4 candidate Kindle ASINs on Amazon Kindle when no ISBN verifies (and cross-checks any linked ISBN across Apple Books, Google Books, and Barnes & Noble).
- Rejects store editions whose title or authors conflict with the book. When multiple verified ebook editions match, Bindery picks the best fit by ebook label, store confirmation, cross-store corroboration, title/author match, completeness, and existing library ID match.

### 3. Per-Field Store Precedence & Publication Dates

When verified stores disagree (and deterministic rules apply or the local model is below 80% confidence), Bindery resolves each field using store precedence:

| Field(s) | Precedence Order | Additional Rules |
| --- | --- | --- |
| **Title, Authors, Language** | Apple Books → Google Books → Amazon Kindle → Barnes & Noble | Merge mode avoids title churn when an existing mixed-case title matches after normalization. |
| **Publisher** | Apple Books → Amazon Kindle → Barnes & Noble → Google Books | Strips Google Books `+ ORM` suffixes and deprioritizes author-as-publisher entries when a real imprint is available. |
| **Series & Series Number** | Amazon Kindle → Barnes & Noble → Google Books → Apple Books | Normalizes trailing `"series"` suffixes; only updates `series` when a numeric `series_index` is confirmed. |
| **Publication Date** | Earliest valid `YYYY-MM-DD` across stores | Breaks ties by store order and rejects invalid or conflicting dates; partial dates emit disagreement notes only and leave `pubdate` unchanged when no store provides a full `YYYY-MM-DD` date. |

### 4. Cover Comparison & Safety

- **Cover selection:** Honors EXIF orientation, filters placeholders and low-detail thumbnails, and keeps high-quality matching covers (≥ 600 × 800 with sufficient edge detail). Among verified matching candidates, Bindery selects the highest-resolution, sharpest image before breaking ties by store order. Different artwork requires corroboration (matching the embedded book cover or multiple stores) before suggesting a replacement.
- **Non-destructive & concurrency-safe:** Original ebook files on disk are never modified. Before saving, Bindery re-verifies its snapshot of book metadata, format file sizes/timestamps, and cover SHA-256—skipping any book that changed since preview.

---

## Optional Local Decision Model

Repair works completely deterministically out of the box with no model download. For harder title and publisher edge cases, you can optionally download a small pure-Rust local decision model from **Repair settings…**:

- **Model:** `OnePass Qwen3 0.6B (Q4_K_M)` (~408 MB total: `onepass-qwen3-0.6b-Q4_K_M.gguf` + `tokenizer.json`), running locally on CPU via `candle-core` and `candle-transformers`.
- **What it decides:** Breaks ties when verified stores disagree on `title` or `publisher` (including offering the existing library publisher as a `Library` option in Merge mode while isolating Wipe mode from existing library metadata), and decides whether to keep an existing clean title when a single store appends a long promotional subtitle (> 20 characters longer).
- **What the model sees:** The verified ISBN or ASIN, the ebook’s title, authors and publisher when available, and the fields already selected for this edition. Each option lists every store that supplied that value. Merge includes current library metadata. Wipe leaves those values out of the prompt.
- **How choices are scored** — Bindery loads the model only when a decision is needed. Each candidate gets a turn in every answer position so that a preference for the first letter cannot decide the result. Bindery averages the scores before applying softmax. Below **80% confidence**, or when an option cannot be shown in full, the usual store order applies.
- **Integrity & prompt safety:** Downloaded over HTTPS from validated public hosts into temporary `.part` files with exact byte-size checks and pinned SHA-256 verification on both download and every load. Untrusted store metadata is stripped of chat-template tokens (`<|im_start|>`, `<|im_end|>`, `<|endoftext|>`) before inference.
- **Cache paths & clean removal:** Remove anytime via **Repair settings… → Remove model** (deletes the model subfolder and prunes `models/` if empty), or delete the platform model directory directly:
  - **macOS:** `~/Library/Caches/bindery/models`
  - **Linux:** `~/.cache/bindery/models` *(or `$XDG_CACHE_HOME/bindery/models`)*
  - **Windows:** `%LOCALAPPDATA%\bindery\models`
  - **Override:** Set `BINDERY_MODEL_DIR`.

---

## Optional Google Books API Key

Open **Repair settings…** to save, replace, or clear an optional Google Books API key (masked during entry, saved with owner-only `0600` permissions on Unix to `plugins/ebook_metadata_repair.json`, and shared with the upstream Calibre plugin).

---

## Testing

```sh
cargo test --locked --manifest-path rust/repair/Cargo.toml
cargo test --locked --manifest-path rust/desktop/Cargo.toml review_discard_page_and_apply_from_rune
```
