# PalmDOC records

The dependency-free Rust library implements the PalmDOC compression used in MOBI6, KF8/AZW3 and PalmDOC PDB books. The existing readers and writers select it through `calibre.ebooks.compression.palmdoc`. A local helper handles all records in one conversion process, which also works with a signed calibre installation on macOS.

Build from the calibre checkout root.

```sh
cargo build --locked --release --manifest-path rust/palmdoc/Cargo.toml
export CALIBRE_DEVELOP_FROM="$PWD/src"
calibre-debug rust/palmdoc/verify.py
```

Use calibre 9.20's binary folder on your PATH. Develop mode finds the release helper in the crate's target directory. For a custom Cargo target directory, set `CALIBRE_PALMDOC_HELPER` to the absolute binary path. An empty value selects the stock codec for comparisons. Existing installations use their bundled C codec when the Rust helper is absent.

The verification program runs calibre's PalmDOC tests, seeded compression/round-trip comparisons, decoder cases, concurrent requests and a fork check on supporting systems. Compression bytes must match calibre, including tie breaking, the 2047-byte window and trailing literals. The decoder accepts truncated literals, out-of-range and incomplete repeats as in calibre. A malformed repeat with distance zero has no defined source bytes. Rust returns a value error for that input.

The macOS 9.20 check also converted a 460-paragraph HTML book to MOBI, AZW3 and PalmDOC PDB, then converted each to plain text, once with each codec. All three pairs produced byte-identical text. The helper ran in both conversion directions. This covers PalmDOC records. MOBI headers, other compression algorithms, metadata and layout continue through calibre.
