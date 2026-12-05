# Format Support & Conversion

`calibre-formats` is Calibre Rune's in-process ebook engine. It handles format conversion, searchable text extraction, metadata read/write, and native cover art generation.

---

## Supported Formats

### Output Formats (18 Reflowable Formats)

Calibre 9.20 lists 20 output plugins; legacy Sony LRF and PDF conversion are excluded, leaving all 18 retained reflowable formats written through the native OEB conversion pipeline:

| Family | Output extensions |
| --- | --- |
| **EPUB & Kindle** | `epub`, `kepub`, `azw3`, `mobi` |
| **Documents & Markup** | `docx`, `fb2`, `htmlz`, `oeb` (directory), `rtf`, `zip` |
| **Classic E-Readers** | `lit`, `pdb` (PalmDOC), `pmlz`, `rb` (RocketBook), `snb`, `tcr` |
| **Plain Text** | `txt`, `txtz` |

### Input Formats (45 Extensions)

The input registry supports all 45 retained calibre ebook, document, comic, and archive formats—including EPUB, KEPUB, AZW3, MOBI, DOCX, ODT, RTF, FB2/FBZ, HTML/HTMLZ, TXT/TXTZ, Markdown, Textile, CHM, DjVu (`djv`/`djvu`), PalmDOC/PML/Haodoo (`pdb`/`updb`/`pml`/`pmlz`), RocketBook (`rb`), SNB, LIT, TCR, and comic/book archives (`cbz`, `cbr`, `cb7`, `cbc`, `rar`, `zip`).

Excluded inputs: legacy Sony LRF/LRX, Amazon Topaz (`tpz`/`azw1`), PDF conversion, and Python news recipes (`recipe`, `downloaded_recipe`).

### Embedded Metadata Read & Write (14 Formats)

Both **Save a copy…** and outgoing device transfers embed current library metadata and cover art into a fresh copy without altering the library file:

| Format | Notes |
| --- | --- |
| **EPUB 2 / EPUB 3 / KEPUB** | Updates OPF fields and cover in place, preserving unrelated ZIP members, OPF nodes, and encoding. Signed EPUBs are left unmodified. |
| **AZW3 / MOBI** | Edits Palm record directory, EXTH headers, and cover/thumbnail records across MOBI6, KF8, and dual-format files while preserving unrelated records. |
| **PDF** | Reads and writes Info dictionary + XMP metadata and extracts page-1 covers. (PDF conversion is excluded; storage, metadata, search, View, transfers, and DRM import are supported.) |
| **DOCX** | Updates Word document properties and designated package thumbnail; preserves body and native footnotes/endnotes. |
| **HTMLZ / TXTZ** | Updates embedded OPF sidecar and cover inside the archive. |
| **FB2 / FBZ** | Updates FictionBook metadata and embedded cover binary. |
| **ODT / RTF / PDB** | Reads and updates native document metadata fields cleanly. |

Standalone `metadata.opf` sidecars and clear Kindle KFX `CONT` records are also read by `read_metadata`.

---

## Conversion Pipeline & Settings

- **Native OEB pipeline (`oeb/flatcss.rs`, `oeb/transforms.rs`):** Implements CSS flattening, `KeyMapper`/`ScaleMapper` font rescaling, `filter_css`, `extra_css`, paragraph spacing and blank-line insertion, text justification, table linearization, smarten/unsmarten punctuation (including the native `textile-punctuation` port), data-URL image extraction, metadata jackets, `remove_first_image`, fake/Adobe margin removal, and regex search & replace.
- **EPUB settings:** Choose EPUB 2 or EPUB 3 output, inline TOC placement (start or end), flattened archive layout, image dimension caps (PNG/JPEG/GIF), `dont_split_on_page_breaks`, and `flow_size` chapter splitting (default 260 KiB; `0` disables size splitting).
- **KEPUB settings:** Produces EPUB 3 packages with Kobo pagination spans and scripts, configurable justification, hyphenation, image caps, and `flow_size` (default 512 KiB). Both `.kepub` and `.kepub.epub` inputs can be exported back to clean standard EPUB with Kobo wrappers stripped and publisher assets preserved byte-for-byte.
- **DOCX footnotes:** Defaults to native Word footnotes (`DocxNotes::Footnotes`), with `Endnotes` and `Links` modes available. Word import preserves native notes when converting to EPUB or HTMLZ.
- **Text & Markup output:** `TextOptions` supports `Plain`, `Markdown`, and `Textile` formatting, with configurable link/image rendering and punctuation unsmartening.
- **Multi-file HTML & containers:** Local HTML imports follow chapter links up to 5 levels deep within the book directory while preserving stylesheets, fonts, images, and anchors. DjVu extracts embedded text layers directly (no OCR engine is bundled).
- **PalmDOC codec (`rust/palmdoc`):** Implements calibre's exact LZ77 compression/decompression framing for PalmDOC PDB/MOBI payloads.
- **Cover generation:** `cover::generate` renders crisp 1200 × 1600 title-and-author covers with Unicode shaping using the bundled Inter font ([Inter license](assets/Inter-LICENSE.txt)) and system fallback fonts.

---

## Verification

Run the native test suite:

```sh
cargo test --locked --manifest-path rust/formats/Cargo.toml
cargo test --locked --manifest-path rust/palmdoc/Cargo.toml
cargo test --locked --manifest-path rust/textile-punctuation/Cargo.toml
```

Compare against a separate stock calibre 9.20 installation:

```sh
cargo build --locked --manifest-path rust/formats/Cargo.toml --example convert
export CALIBRE_BIN_DIR="/path/to/calibre/bin"

python3 rust/formats/tests/oeb_pipeline.py compare
python3 rust/formats/tests/core_metadata.py
python3 rust/formats/tests/embedded_publication.py
python3 rust/formats/tests/rtf_odt_pdb.py
python3 rust/formats/tests/textile.py "$CALIBRE_BIN_DIR/ebook-convert" rust/formats/target/debug/examples/convert
python3 rust/formats/verify.py "$CALIBRE_BIN_DIR" rust/formats/target/debug/examples/convert
python3 rust/formats/verify_inputs.py "$CALIBRE_BIN_DIR" rust/formats/target/debug/examples/convert
"$CALIBRE_BIN_DIR/calibre-debug" -e rust/palmdoc/verify.py
```

---

## Third-Party Format Libraries

`calibre-formats` builds on [ebook-rs](https://github.com/SV-stark/ebook-rs) (MIT), [boko](https://github.com/zacharydenton/boko) (GPL-3.0-or-later), [libchm](https://github.com/trypsynth/libchm) (MIT), [sevenz-rust2](https://github.com/hasenbanck/sevenz-rust2) (Apache-2.0), [rars](https://github.com/bitplane/rars) (Apache-2.0), and [djvu-bzz](https://github.com/matyushkin/djvu-rs) (MIT).
