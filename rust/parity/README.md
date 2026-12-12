# Calibre backwards compatibility

The [compatibility workflow](../../.github/workflows/compatibility.yml) runs in CI and before the release builds. A failed check blocks packaging and publication in the release workflow. Stock calibre runs only in the test job. Neither installation is a Bindery runtime dependency.

## What the gate checks

1. Stock calibre 8.16.2 creates a schema 26 library. A second test starts with calibre 9.20.0 and schema 28. Each library contains a TXT and an EPUB for the same book, two authors, tags, an ISBN, a language, a fractional series number and a custom text column.
2. Bindery opens the library, upgrades it to schema 28 if needed, renames the book and writes an OPF backup. The test copies only that OPF and the two book files to a separate folder before calibre reopens the library.
3. Calibre 9.20 reads the edited library and rebuilds the separate copy. The tests compare book ID, UUID, metadata, custom column value and the exact bytes of both formats. The original calibre release reopens the edited library and changes the publisher. Bindery reads that change back.
4. Bindery sends a book to a temporary folder. Calibre 9.20 decodes and rewrites the device cache. The test compares the metadata, path and identifiers, then checks that Bindery can reopen the rewritten cache.
5. Mounted storage, virtual MTP and loopback wireless tests exercise book replacement, missing and conflicting identities, partial batches and changed destinations. Mounted tests also cover case-only renames, damaged caches and unreadable drive information. Virtual MTP tests check incomplete listings, distinct Unicode paths and shared Kindle companion folders. The wireless client exercises both immediate and deferred replies to cache requests and repeated uploads to the same inventory.
6. The live template test compares 54 expressions and rejection cases with calibre 9.20. The native driver suite includes 15 recorded Kobo cases from calibre 9.20’s `KOBOTOUCH.set_core_metadata`. These check series display text, series IDs, numeric order and language in simulated Kobo databases.
7. The live driver comparison checks all 106 built-in registrations, including platform declarations, default status and model settings keys. For each of 104 storage profiles it compares upload and scan defaults, display names, runtime cache names, nine filenames and simulated two-volume ordering on Linux, macOS and Windows. It also checks numeric USB matches and rejections for 103 drivers. Names exercise Unicode, punctuation, reserved names, leading underscores, tag directories, traversal components and dated News issues. Synthetic manufacturer, product and serial strings exercise the additional model checks. A further 32 Kobo and Tolino cases check model names against USB product IDs and simulated firmware version files. Synthetic Linux block devices cover the Sony PRS-T1 data-mode probe. Physical USB detection and the Windows MTP backend still require platform testing.

## Running locally

Close other calibre processes first. The calibre command line uses a process lock even for separate libraries. Point both variables to directories containing the official executables, then run the following from the repository root.

```sh
(
  set -eu
  export CALIBRE_LEGACY_BIN=/opt/calibre-8.16.2
  export CALIBRE_CURRENT_BIN=/opt/calibre-9.20.0
  config=$(mktemp -d)
  trap 'rm -rf "$config"' EXIT
  export BINDERY_CONFIG_DIRECTORY="$config"
  cd rust/devices
  cargo test --locked --lib --test transfer_and_wireless --test comprehensive --test driver_parity --test calibre_compatibility -- --include-ignored --test-threads=1
)
```

Normal `cargo test` runs the recorded driver cases and skips the four tests that need external programs. The workflow explicitly runs all four and fails if an executable is missing. It checks each Linux archive against its pinned SHA-512 digest before extraction. When updating the reference version, verify the digest against the upstream release, review any changed output and retain a separate legacy migration case.

## Limits

Opening a legacy library upgrades its database in place. Keep a full copy before migrating. Passing this gate establishes the specific read and edit paths above. It does not establish that every older release can perform every operation on a newer schema. An OPF rebuild alone cannot recover all database settings, including saved searches and per-book conversion options. Physical reader firmware and real USB or wireless transfers require separate testing.
