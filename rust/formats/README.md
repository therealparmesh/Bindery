# Format Support and Conversion

`bindery-formats` is Bindery's in-process ebook engine, built on [ebook-rs](https://github.com/SV-stark/ebook-rs) (`v0.22.0`). It handles format conversion, Kobo KEPUB export, full-text extraction, in-place metadata reading and writing, and cover generation.

## Supported Formats

### Output Formats (29 Canonical Formats + Aliases)

| Family | Extensions |
| --- | --- |
| **EPUB, Kobo, and Kindle** | `epub` (`epub3`), `kepub`, `azw3`, `mobi`, `kfx` |
| **Documents and Markup** | `adoc` (`asciidoc`), `docx`, `fb2`, `html` (`htm`, `xhtml`), `htmlz`, `md` (`markdown`), `odt`, `oeb` (directory), `oebzip`, `org`, `pdf`, `pptx`, `rst`, `rtf`, `tex` (`latex`), `typ` (`typst`), `zip` |
| **Classic E-Readers** | `lit`, `pdb` (PalmDOC), `pmlz`, `rb` (RocketBook), `tcr` |
| **Plain Text** | `txt`, `txtz` |

### Input Formats (47 Extensions)

`adoc`, `asciidoc`, `azw`, `azw3`, `azw4`, `cbz`, `docm`, `docx`, `epub`, `fb2`, `fbz`, `htm`, `html`, `htmlz`, `kepub`, `kfx`, `latex`, `lit`, `markdown`, `md`, `mobi`, `odt`, `oeb`, `oebzip`, `opf`, `org`, `pdb`, `pdf`, `pmlz`, `pobi`, `pptx`, `prc`, `rb`, `rst`, `rtf`, `shtm`, `shtml`, `tcr`, `tex`, `text`, `txt`, `txtz`, `typ`, `typst`, `xhtm`, `xhtml`, `zip`.

Not supported: Sony LRF/LRX, Amazon Topaz (`tpz`/`azw1`), and Python news recipes.

## Embedded Metadata (20 Extensions)

**Update metadata inside files** replaces the selected books’ writable files in the library. Back up any originals you want to keep. Conversions, **Save single format copy…**, and reader transfers apply metadata to a separate copy. The fields, custom columns, and cover art a copy can carry depend on the format. Bindery also reads standalone `metadata.opf` sidecars.

| Format | Behavior |
| --- | --- |
| **EPUB 2 / EPUB 3 / KEPUB** | Updates OPF metadata (including EPUB 3 `belongs-to-collection`, `file-as`, `dcterms:modified`, custom identifiers, and `calibre:user_metadata`) and cover/SVG wrappers in place while preserving unrelated archive entries, OPF nodes, and encoding. Signed EPUBs are left untouched. |
| **AZW3 / MOBI** | Updates Palm record directories, EXTH headers (preserving `mobi-asin` on ISBN edits), and cover/thumbnail records across MOBI6, KF8, and dual-format files. |
| **KFX** | Losslessly reads and updates bibliographic entities (`title`, `authors`, `comments`, `publisher`, `pubdate`, `languages`, `ASIN`/`content_id`) and covers inside DRM-free KFX `CONT` containers while preserving body entities, symbol tables, and trailer hashes. DRM-protected containers are left untouched. |
| **PDF** | Reads and writes the Info dictionary and XMP metadata (`<?xpacket?>`, `calibre:series`, `calibre:custom_metadata`) and extracts page-1 covers. |
| **DOCX / DOCM** | Updates Word document properties and package thumbnails without touching body content. |
| **HTMLZ / TXTZ / OEBZIP** | Updates the embedded OPF sidecar and cover inside the archive. |
| **FB2 / FBZ** | Updates FictionBook metadata and embedded cover binary. |
| **ODT / RTF / PDB** | Reads and writes native document metadata fields. |

## Engine Capabilities

- **Conversion:** Supports smart typography, paragraph-spacing removal (empty-paragraph stripping plus CSS margin collapse), regex search-and-replace (including Python-style `\1` and `\g<name>` backreferences), custom CSS, EPUB optimization, lossless in-place EPUB↔KEPUB instrumentation/stripping, `.fbz`/`.azw4`/HUFF-CDIC MOBI unwrapping, and atomic writes via a sibling temporary file.
- **OEB exports** use a folder. Choose a new folder if you added files to an earlier export. Bindery refuses to replace a folder that contains files outside its package manifest.
- **Metadata preservation:** Library conversions pass title, authors, and cover into `ebook-rs`, then run Bindery's metadata writer on writable outputs so series, publisher, tags, languages, dates, comments, ratings, identifiers, sort fields, and custom columns match the library.
- **Kobo KEPUB and CSS on send:** Injects CSS in place for existing EPUB/KEPUB archives to avoid re-serialization, converts EPUB to KEPUB when configured, and applies library metadata and plugboards to the transferred copy.
- **Full-text search:** Extracts searchable text across ebooks and PDFs via `ebook-rs`.
- **Cover generation:** Renders 1200 × 1600 title-and-author covers with Unicode shaping using the bundled Inter font ([license](assets/Inter-LICENSE.txt)) and system fallbacks.

## Third-Party Libraries

Built on [ebook-rs](https://github.com/SV-stark/ebook-rs) (MIT), [lopdf](https://github.com/J-F-Liu/lopdf) (MIT), and [hayro](https://github.com/LaurenzV/hayro) (Apache-2.0).
