# PalmDOC records

The dependency-free Rust library implements the PalmDOC compression used by `calibre-formats` for MOBI6, KF8/AZW3, and PalmDOC PDB books.

## Verify against calibre 9.20

Run the reference verifier inside stock calibre 9.20's `calibre-debug` from the checkout root:

```sh
cargo test --locked --manifest-path rust/palmdoc/Cargo.toml
"$CALIBRE_BIN_DIR/calibre-debug" -e rust/palmdoc/verify.py
```

The verifier runs 1,962 seeded compression/round-trip comparisons and 352 decoder streams against stock calibre 9.20. Compression bytes match stock calibre exactly, including tie breaking, the 2047-byte window, and trailing literals. The decoder accepts truncated literals and out-of-range/incomplete repeats as in stock calibre, while returning an error on malformed distance-zero repeats.
