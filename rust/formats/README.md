# Format Support & Conversion

`bindery-formats` is Bindery's in-process ebook engine, powered by [ebook-rs](https://github.com/SV-stark/ebook-rs) (`v0.21.0`). It handles format conversion, Kobo KEPUB export, searchable text extraction, metadata reading & in-place Calibre metadata embedding, and native cover art generation.

---

## Supported Formats

### Output Formats (29 Canonical Formats + Extension Aliases)

| Family | Output extensions |
| --- | --- |
| **EPUB, Kobo & Kindle** | `epub` (`epub3`), `kepub`, `azw3`, `mobi`, `kfx` |
| **Documents & Markup** | `adoc` (`asciidoc`), `docx`, `fb2`, `html` (`htm`, `xhtml`), `htmlz`, `md` (`markdown`), `odt`, `oeb` (directory), `oebzip`, `org`, `pdf`, `pptx`, `rst`, `rtf`, `tex` (`latex`), `typ` (`typst`), `zip` |
| **Classic E-Readers** | `lit`, `pdb` (PalmDOC), `pmlz`, `rb` (RocketBook), `tcr` |
| **Plain Text** | `txt`, `txtz` |

### Input Formats (42 Extensions)

`adoc`, `asciidoc`, `azw`, `azw3`, `azw4`, `cbz`, `docx`, `epub`, `fb2`, `fbz`, `htm`, `html`, `htmlz`, `kepub`, `kfx`, `latex`, `lit`, `markdown`, `md`, `mobi`, `odt`, `oeb`, `oebzip`, `opf`, `org`, `pdb`, `pdf`, `pmlz`, `pobi`, `pptx`, `prc`, `rb`, `rst`, `rtf`, `tcr`, `tex`, `txt`, `txtz`, `typ`, `typst`, `xhtml`, `zip`.

Excluded from conversion: legacy Sony LRF/LRX, Amazon Topaz (`tpz`/`azw1`), and Python news recipes.

### Embedded Metadata Read & Write (18 Extensions)

Conversions, **Save a copy…**, **Embed metadata**, and outgoing device transfers embed current library metadata, custom columns (`calibre:user_metadata`), and cover art into the target file without altering the original library source file:

| Format | Notes |
| --- | --- |
| **EPUB 2 / EPUB 3 / KEPUB** | Updates OPF fields (including EPUB 3 native `belongs-to-collection`, `file-as`, `dcterms:modified`, bare custom identifiers, and `calibre:user_metadata`) and cover/SVG wrapper in place while preserving unrelated ZIP members, OPF nodes, and encoding. Signed EPUBs are left unmodified. |
| **AZW3 / MOBI** | Edits Palm record directory, EXTH headers (preserving existing `mobi-asin` on ISBN edits), MOBI6 NCX TOC, and cover/resized-JPEG thumbnail records across MOBI6, KF8, and dual-format files while preserving unrelated records. |
| **KFX** | Losslessly reads and edits bibliographic metadata entities (`title`, `authors`, `comments`, `publisher`, `pubdate`, `languages`, `ASIN`/`content_id`) and cover images inside DRM-free KFX `CONT` containers while preserving body entities, symbol tables, and trailer hashes. DRM-protected KFX containers are left unmodified. |
| **PDF** | Reads and writes Info dictionary + XMP metadata (`<?xpacket?>`, `calibre:series`, `calibre:custom_metadata`) and extracts page-1 covers. |
| **DOCX** | Updates Word document properties and designated package thumbnail while preserving body content. |
| **HTMLZ / TXTZ** | Updates embedded OPF sidecar and cover inside the archive. |
| **FB2 / FBZ** | Updates FictionBook metadata and embedded cover binary. |
| **ODT / RTF / PDB** | Reads and updates native document metadata fields cleanly. |

Standalone `metadata.opf` sidecars are also read by `read_metadata`.

---

## Conversion & Library Capabilities

- **Conversion (`convert` / `convert_with_options`):** Runs `ebook-rs`'s `export_format_bytes_with_pipeline` with `TransformPipeline` (`SmartTypographyTransform`, `StripEmptyParagraphsTransform`, `RegexReplaceTransform` with Python-style `\1` / `\g<name>` backreferences) and `ConversionOptions` (`title`, `author`, `cover_image`, `extra_css`, `optimize_epub`), writing atomically via a sibling temp file.
- **Metadata preservation on conversion:** `bindery-catalogue::conversion::convert` passes Bindery's title, authors, and cover into `ebook-rs` and then runs `edit_library_metadata` on writable outputs so all library metadata (series, publisher, tags, languages, pubdate, comments, rating, identifiers, sort fields, `calibre:user_metadata` custom columns, and cover) matches the library identically without modifying the original source file.
- **Kobo KEPUB & CSS on send:** Uses in-place ZIP CSS injection for non-converted EPUB/KEPUB transfers (preserving archive structure and avoiding re-serialization), falls back to `convert_with_options` (via `ebook-rs`'s KEPUB export and native `extra_css`) when converting EPUB to KEPUB or when needed, and preserves library and plugboard metadata on the transferred copy.
- **Full-text extraction (`searchable_text`):** Uses `ebook-rs::Book::from_file` across ebooks and PDFs.
- **PalmDOC & KFX helpers:** Delegates PalmDOC decompression (`ebook_rs::mobi::decompress_palmdoc`) and KFX Ion parsing (`ebook_rs::kfx::ion`) directly to `ebook-rs`.
- **Cover generation:** `cover::generate` renders crisp 1200 × 1600 title-and-author covers with Unicode shaping using the bundled Inter font ([Inter license](assets/Inter-LICENSE.txt)) and system fallback fonts.

---

## Testing

```sh
cargo test --locked --manifest-path rust/formats/Cargo.toml
```

---

## Third-Party Format Libraries

`bindery-formats` builds on [ebook-rs](https://github.com/SV-stark/ebook-rs) (MIT), [lopdf](https://github.com/J-F-Liu/lopdf) (MIT), and [hayro](https://github.com/LaurenzV/hayro) (Apache-2.0).
