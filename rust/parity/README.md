# Calibre Compatibility Tests

The [compatibility workflow](../../.github/workflows/compatibility.yml) runs in CI and gates release builds. Stock Calibre runs only inside this test job—it is never a Bindery runtime dependency.

## Coverage

| Area | What Is Verified |
| --- | --- |
| **Library and schema** | Creates schema 26 (legacy Calibre 8.16.2) and schema 28 (Calibre 9.20.0) libraries with multi-format books, multiple authors, tags, ISBN, language, fractional series, and custom columns. Verifies in-place upgrade, OPF rebuild in Calibre 9.20.0, byte-exact format preservation, and round-trip edits back from Calibre. |
| **Device transfers** | Sends books to temporary folders, validates Calibre 9.20.0 cache decoding/rewriting, and exercises mounted storage, virtual MTP, and loopback wireless transfers (UUID-checked replacements, partial batches, case-only renames, damaged caches, unreadable drive info, and Unicode paths). |
| **Templates and drivers** | Compares 54 template expressions against Calibre 9.20.0, 15 recorded `KOBOTOUCH.set_core_metadata` cases, all 106 driver registrations, 103 USB storage profiles, 1,519 MTP vendor/product IDs, and 2,430 MTP/wireless upload paths. |
| **Full storage round-trip** | Runs Bindery and Calibre 9.20.0 side by side across all 104 storage profiles (3 destinations each), comparing paths, metadata, drive records, and file lists after send, sync, and delete. |

Note: Bindery intentionally rewrites `NUL.txt` to `NUL_.txt` to avoid reserved Windows filenames.

## Running Locally

Close any running Calibre processes first (the Calibre CLI holds a global process lock). Point `CALIBRE_LEGACY_BIN` and `CALIBRE_CURRENT_BIN` to official Calibre 8.16.2 and 9.20.0 directories, then run from the repository root:

```sh
(
  set -eu
  export CALIBRE_LEGACY_BIN=/opt/calibre-8.16.2
  export CALIBRE_CURRENT_BIN=/opt/calibre-9.20.0
  config=$(mktemp -d)
  trap 'rm -rf "$config"' EXIT
  export BINDERY_CONFIG_DIRECTORY="$config"
  cd rust/devices
  cargo test --locked --package mtp-rs --features virtual-device --lib
  cargo test --locked --lib --test transfer_and_wireless --test comprehensive --test driver_parity --test calibre_compatibility -- --include-ignored --test-threads=1
)
```

Standard `cargo test` runs the recorded driver cases and skips the five tests requiring external Calibre binaries. CI verifies each Linux Calibre archive against its pinned SHA-512 digest before extraction. The separate MTP suite uses virtual readers and leaves its six physical-device tests disabled.

## Scope and Limits

- Opening a legacy library upgrades its SQLite schema in place—back up the library first.
- Passing this suite validates the tested read, edit, and migration paths; it does not guarantee every older Calibre release can perform every operation on a newer schema.
- An OPF rebuild alone cannot restore saved searches or per-book conversion settings.
- Physical USB detection, ejection, and reader firmware behavior require hardware testing.
