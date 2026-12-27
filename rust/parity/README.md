# Calibre Compatibility and Standalone Verification

This directory holds Bindery's standalone Linux runtime verification harness ([`linux-standalone.Dockerfile`](linux-standalone.Dockerfile) and [`linux_standalone.sh`](linux_standalone.sh)) and documents the automated Calibre compatibility suite ([`.github/workflows/compatibility.yml`](../../.github/workflows/compatibility.yml)), which gates every release build.

> [!NOTE]
> Stock Calibre runs **only** inside this compatibility test job—it is never a Bindery runtime or build dependency.

---

## What Is Verified

### 1. Stock Calibre Compatibility Suite (`rust/devices/tests/calibre_compatibility.rs`)

| Area | Coverage |
| --- | --- |
| **Library & SQLite schema** | Creates schema 26 (legacy Calibre 8.16.2) and schema 28 (Calibre 9.21.0) libraries with multi-format books, multiple authors, tags, ISBN, language, fractional series, and custom columns. Verifies in-place schema upgrade, OPF rebuild in Calibre 9.21.0, byte-exact format preservation, and round-trip edits back from Calibre. Rebuilds category notes from backup files and checks the restored text, search results, and attachment bytes. |
| **Device transfers** | Exercises folder transfers, Calibre 9.21.0 metadata cache decoding/rewriting, mounted storage, virtual MTP (`mtp-rs --features virtual-device`), and loopback Wireless SmartDevice transfers (UUID-checked replacements, partial batches, case-only renames, damaged caches, unreadable drive info, and Unicode paths). |
| **Templates & drivers** | Compares 83 template expressions ([`calibre-templates.txt`](../devices/tests/fixtures/calibre-templates.txt)) against Calibre 9.21.0, 15 recorded `KOBOTOUCH.set_core_metadata` cases, all 106 driver registrations, 103 USB mass-storage profiles, 1,519 MTP vendor/product IDs, and 2,430 MTP/wireless upload paths. |
| **Full storage round-trip** | Runs Bindery and Calibre 9.21.0 side by side across all 104 storage profiles (103 USBMS + Folder, 3 destinations each), comparing paths, metadata, drive records, and file lists after send, sync, and delete. |

Bindery avoids the reserved Windows filename `NUL.txt` by writing `NUL_.txt`. The storage tests also check two deliberate fixes. Bindery removes orphan Sony PRS-T1 thumbnails and deletes books on the simulated Kobo card B volume, which Calibre accepts for uploads but skips during deletion.

### 2. Standalone Linux Runtime Verification (`rust/parity/linux_standalone.sh`)

Runs the packaged Linux `.tar.gz` archive inside a clean Debian Bookworm container ([`linux-standalone.Dockerfile`](linux-standalone.Dockerfile)) with software Vulkan and Xvfb, verifying:

- Zero `calibre`, `python`/`python3`, or Qt packages/libraries present or linked (`ldd -r`).
- Single executable binary (`bindery`), zero symlinks, and bundled `Third-party notices.txt`.
- Real X11 window creation and rendered framebuffer output on launch.

---

## Running Locally

### Stock Calibre Compatibility Suite

Close any running Calibre processes first (the Calibre CLI holds a global process lock). Point `CALIBRE_LEGACY_BIN` and `CALIBRE_CURRENT_BIN` at official Calibre 8.16.2 and 9.21.0 directories, then run from the repository root:

```sh
(
  set -eu
  export CALIBRE_LEGACY_BIN=/opt/calibre-8.16.2
  export CALIBRE_CURRENT_BIN=/opt/calibre-9.21.0
  config=$(mktemp -d)
  trap 'rm -rf "$config"' EXIT
  export BINDERY_CONFIG_DIRECTORY="$config"
  cd rust/devices
  cargo test --locked --package mtp-rs --features virtual-device --lib
  cargo test --locked --lib \
    --test transfer_and_wireless \
    --test comprehensive \
    --test driver_parity \
    --test calibre_compatibility \
    -- --include-ignored --test-threads=1
)
```

Standard `cargo test --locked` runs all recorded parity cases and skips the 5 `#[ignore]` tests that require external Calibre binaries (`legacy_library`, `current_library`, `template_results_and_errors`, `built_in_device_drivers`, and `protocol_upload_paths`). CI verifies each Linux Calibre archive against its pinned SHA-512 digest before extraction. The `mtp-rs` test command uses virtual devices and keeps its 6 physical-device tests ignored.

### Standalone Linux Archive Verification (Docker)

From the repository root (example for `linux/amd64`):

```sh
docker build --platform linux/amd64 -f rust/packager/linux.Dockerfile \
  --build-arg RUST_VERSION="$(rustc --version | cut -d' ' -f2)" \
  --build-arg ARTIFACT="bindery-linux-x86_64.tar.gz" --output type=local,dest=dist .
docker build --platform linux/amd64 -t bindery-linux-test - < rust/parity/linux-standalone.Dockerfile
docker run --rm --platform linux/amd64 \
  -v "$PWD/dist/bindery-linux-x86_64.tar.gz:/release.tar.gz:ro" \
  -v "$PWD/rust/parity/linux_standalone.sh:/check.sh:ro" \
  bindery-linux-test sh /check.sh /release.tar.gz
```

---

## Scope and Limits

- Opening a legacy library upgrades its SQLite schema in place—back up your library first.
- Passing this suite verifies the tested read, edit, and migration paths; it does not guarantee every older Calibre version can perform every operation on a newer schema.
- An OPF rebuild alone cannot restore saved searches or per-book conversion settings.
- Physical USB enumeration, OS ejection, Windows WPD, and reader firmware indexing still require hardware testing.
