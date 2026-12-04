# Textile output punctuation

Calibre calls this transform once per book when producing Textile-formatted TXT with punctuation conversion enabled. Rust recognizes the same 107 rules for literal characters, numeric entities and named entities. The Python implementation remains the reference and handles unavailable helpers or strings that cannot be encoded in UTF-8.

```sh
cargo build --manifest-path rust/textile-punctuation/Cargo.toml --locked --release --no-default-features --bin calibre-textile
```

The standalone build excludes PyO3 so the Windows helper can run without locating a Python DLL. When refreshing the generated bindings, keep the Python-only declarations behind the `python-module` feature and verify the standalone build above.

With `CALIBRE_DEVELOP_FROM` pointing at this checkout's `src`, conversion discovers the release binary automatically. An installed bundle can select it using `CALIBRE_TEXTILE_HELPER`. Set the variable to an empty string to compare the original.

```sh
ebook-convert input.epub book.txt --txt-output-formatting textile --unsmarten-punctuation
```

Rust Anything recorded 332 cases reaching 110 of 110 executable source lines. The first passing gate matched all recorded cases, 16 fresh inputs and 50 perturbed inputs. A real HTML-to-TXT conversion also matched byte for byte. Set `CALIBRE_BIN_DIR` to the 9.20 executable folder and run `rust/textile-punctuation/check-gate.sh` from a POSIX shell with Rust Anything on PATH. Set `PYO3_PYTHON` to a standard CPython executable (tested with 3.14) and `RUST_ANYTHING` to select an alternate binary. Pass `--record` to regenerate cases. The check runs the reference using calibre's embedded Python; the release helper uses a separate Rust process so the signed calibre runtime can use it.
