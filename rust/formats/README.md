# Format Support and Conversion

`bindery-formats` is Bindery's pure-Rust (`#![forbid(unsafe_code)]`), in-process ebook engine built on [ebook-rs](https://github.com/SV-stark/ebook-rs) (`v0.23.1`). It handles format conversion, Kobo KEPUB export, in-place embedded metadata editing, full-text extraction, annotation parsing/export, and cover rendering.

---

## Supported Formats

### Output Formats (29 Canonical Formats + Aliases)

| Family | Canonical Extensions *(Aliases)* |
| --- | --- |
| **EPUB, Kobo & Kindle** | `epub` *(`epub3`)*, `kepub` *(`kepub.epub`)*, `azw3`, `mobi`, `kfx` |
| **Documents & Markup** | `adoc` *(`asciidoc`)*, `docx`, `fb2`, `html` *(`htm`, `xhtml`)*, `htmlz`, `md` *(`markdown`)*, `odt`, `oeb` *(folder)*, `oebzip`, `org`, `pdf`, `pptx`, `rst`, `rtf`, `tex` *(`latex`)*, `typ` *(`typst`)*, `zip` |
| **Classic E-Readers** | `lit`, `pdb` *(PalmDOC)*, `pmlz`, `rb` *(RocketBook)*, `tcr` |
| **Plain Text** | `txt`, `txtz` |

### Input Formats (49 Extensions)

| Family | Extensions |
| --- | --- |
| **Ebooks & Packages** | `azw`, `azw3`, `azw4`, `cbz`, `epub`, `epub3`, `fb2`, `fbz`, `kepub`, `kfx`, `lit`, `mobi`, `oeb`, `oebzip`, `opf`, `pdb`, `pmlz`, `pobi`, `prc`, `rb`, `tcr`, `updb` |
| **Documents & Web** | `docm`, `docx`, `htm`, `html`, `htmlz`, `odt`, `pdf`, `pptx`, `rtf`, `shtm`, `shtml`, `xhtm`, `xhtml`, `zip` |
| **Markup & Text** | `adoc`, `asciidoc`, `latex`, `markdown`, `md`, `org`, `rst`, `tex`, `text`, `txt`, `txtz`, `typ`, `typst` |

Both EPUB 2 and EPUB 3 normally use `.epub`. Bindery also accepts `.epub3` as an alias. The filename alone does not determine the EPUB version.

> [!NOTE]
> **Unsupported formats & DRM policy:** Sony LRF/LRX, Amazon Topaz (`tpz`/`azw1`), and Python news recipes are not supported. Bindery contains **zero DRM-removal code**—encrypted or DRM-protected EPUB, KFX, and Kindle books are cleanly rejected for conversion and full-text extraction without modifying the original file.

---

## Embedded Metadata (22 Writable Extensions)

> [!IMPORTANT]
> **Update metadata inside files** atomically rewrites the selected books' writable files in your library. Back up any originals you want to keep. Format conversions, **Save single format copy…**, and device transfers embed metadata into a separate outgoing copy instead. Standalone `metadata.opf` sidecars are also read directly.

| Format | Read & Write Behavior |
| --- | --- |
| **EPUB 2 / EPUB 3 / KEPUB** | Updates OPF metadata in place (including EPUB 3 `belongs-to-collection`, `file-as`, `dcterms:modified`, custom identifiers, and `calibre:user_metadata`) and cover/SVG wrappers while preserving unrelated ZIP entries, OPF nodes, and XML encoding. Signed EPUBs (`META-INF/signatures.xml`) are left untouched. |
| **AZW3 / MOBI / AZW / AZW4 / PRC / POBI** | Updates Palm record directories, EXTH headers (preserving `mobi-asin` on ISBN edits), and cover/thumbnail records across MOBI6, KF8, and dual-format files. |
| **KFX** | Losslessly reads and edits bibliographic entities (`title`, `authors`, `comments`, `publisher`, `pubdate`, `languages`, `ASIN`/`content_id`) and covers inside DRM-free KFX `CONT` containers while preserving body entities, symbol tables, and trailer hashes. DRM-protected containers (`DRMION` or `bcDRMScheme != 0`) are refused untouched. |
| **PDF** | Reads and writes the PDF Info dictionary and XMP metadata (`<?xpacket?>`, `calibre:series`, `calibre:custom_metadata`) via `lopdf`, and renders page-1 covers via `hayro`. |
| **DOCX / DOCM** | Updates Word document properties and package thumbnails without touching body XML. |
| **HTMLZ / TXTZ / OEBZIP** | Updates the embedded OPF sidecar and cover image inside the archive. |
| **FB2 / FBZ** | Updates FictionBook metadata and embedded binary cover art. |
| **ODT / RTF / PDB / UPDB** | Reads and writes native document metadata fields. |

---

## Engine Capabilities

Bindery uses the parsers, transforms and exporters in `ebook-rs`. It keeps a separate PDF renderer for Unicode text shaping, margins, page numbers, headers and footers. The embedded metadata editors update the original format without converting the book.

- **Conversion pipeline:** Supports smart typography, paragraph-spacing removal (empty-paragraph stripping plus CSS margin collapse), regex search-and-replace (including Python-style `\1`, `\g<name>`, and octal escapes), sanitized custom CSS injection across EPUB/HTML/Kindle/KFX/LIT outputs, `.fbz` / `.azw4` (embedded PDF) / HUFF-CDIC MOBI unwrapping, and atomic temp-file writes (`sync_all` + `persist`).
- **Chapter links:** When HTML, HTMLZ, ZIP or Markdown combines chapters into one document, Bindery redirects links between XHTML chapters to anchors in that document.
- **Safe OEB folder exports:** OEB exports target a directory. Bindery verifies that every file inside an existing destination directory belongs to its `content.opf` manifest before replacing it, refusing to overwrite folders with unrelated files.
- **Library metadata preservation:** Conversions pass title, authors, and cover art to `ebook-rs`, then run Bindery's native metadata writer on writable outputs so series, publisher, tags, languages, dates, comments, ratings, identifiers, sort fields, and custom columns stay aligned with `metadata.db`.
- **Kobo KEPUB & CSS on send:** Converts EPUB to KEPUB (avoiding double-wrapping books that already carry Kobo span markup), injects configured Kobo CSS/hyphenation via `ebook-rs`, and embeds library metadata, cover art, and plugboards into the outgoing copy.
- **Full-text extraction:** Extracts spine-order body text across supported ebook formats and PDFs (excluding image-only `cbz`) to feed `bindery-catalogue`'s incremental SQLite FTS5 search index.
- **Annotation parsing & export:** Preserves Calibre highlight IDs and reading positions on EPUB and KEPUB imports. Extracts embedded PDF `/Annots` (`lopdf`), parses Kindle `My Clippings.txt` and KOReader `.sdr/*.lua` sidecars, and exports annotations to Markdown or W3C Web Annotation JSON-LD.
- **Cover rendering & trimming:** Generates 1200 × 1600 Unicode-shaped covers with `cosmic-text` using the bundled Inter font ([`assets/Inter-LICENSE.txt`](assets/Inter-LICENSE.txt)) plus system fallbacks, and provides alpha-aware uniform-margin trimming.

---

## Testing & Third-Party Crates

```sh
cargo test --locked --manifest-path rust/formats/Cargo.toml
```

Built on [ebook-rs](https://github.com/SV-stark/ebook-rs) (MIT), [lopdf](https://github.com/J-F-Liu/lopdf) (MIT), and [hayro](https://github.com/LaurenzV/hayro) (Apache-2.0).
