# Textile output punctuation

`calibre-formats` calls this native Rust crate when producing Textile-formatted TXT output with punctuation unsmartening enabled. It implements the same 107 rules for literal characters, numeric entities, and named entities as calibre 9.20.

## Verify with Rust Anything

`rust-anything` recorded 332 cases reaching 110 of 110 executable source lines of calibre 9.20's Python reference, plus 16 fresh and 50 perturbed held-out inputs.

```sh
cargo test --locked --manifest-path rust/textile-punctuation/Cargo.toml
CALIBRE_BIN_DIR=/path/to/calibre/bin RUST_ANYTHING=/path/to/rust-anything \
  bash rust/textile-punctuation/check-gate.sh
```
