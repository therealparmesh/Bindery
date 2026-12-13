# Calibre backwards compatibility

The [compatibility workflow](../../.github/workflows/compatibility.yml) runs in CI and before the release builds. A failed check blocks packaging and publication in the release workflow. Stock calibre runs only in the test job. Neither installation is a Bindery runtime dependency.

## What the gate checks

1. Stock calibre 8.16.2 creates a schema 26 library. A second test starts with calibre 9.20.0 and schema 28. Each library contains a TXT and an EPUB for the same book, two authors, tags, an ISBN, a language, a fractional series number and a custom text column.
2. Bindery opens the library, upgrades it to schema 28 if needed, renames the book and writes an OPF backup. The test copies only that OPF and the two book files to a separate folder before calibre reopens the library.
3. Calibre 9.20 reads the edited library and rebuilds the separate copy. The tests compare book ID, UUID, metadata, custom column value and the exact bytes of both formats. The original calibre release reopens the edited library and changes the publisher. Bindery reads that change back.
4. Bindery sends a book to a temporary folder. Calibre 9.20 decodes and rewrites the device cache. The test compares the metadata, path and identifiers, then checks that Bindery can reopen the rewritten cache.
5. Mounted storage, virtual MTP and loopback wireless tests exercise book replacement, missing and conflicting identities, partial batches and changed destinations. Mounted tests also cover case-only renames, damaged caches and unreadable drive information. Virtual MTP tests check incomplete listings, distinct Unicode paths and shared Kindle companion folders. The wireless client exercises both immediate and deferred replies to cache requests and repeated uploads to the same inventory.
6. The live template test compares 54 expressions and rejection cases with calibre 9.20. The native driver suite includes 15 recorded Kobo cases from calibre 9.20’s `KOBOTOUCH.set_core_metadata`. These check series display text, series IDs, numeric order and language in simulated Kobo databases.
7. The live driver comparison checks all 106 registrations, USB matching for 103 storage drivers and 1,519 MTP vendor/product pairs. For 104 storage profiles including the folder driver, it compares defaults, cache names, simulated drive ordering and upload paths for 16 titles in each advertised format plus EPUB. Bindery deliberately changes `NUL.txt` to `NUL_.txt` to avoid a reserved Windows name. Linux runs the comparison with the Windows MTP platform added to the reference registration. Simulated USB product IDs and firmware markers check Kobo and Tolino model names. Separate synthetic tests cover Sony PRS-T1 storage detection.
8. The protocol test compares 2,430 MTP and wireless upload paths against Calibre 9.20. It checks generated names without transferring files to a reader.
9. With `CALIBRE_CURRENT_BIN` set, the storage round-trip test runs Bindery and Calibre 9.20 on separate temporary readers for all 104 profiles and three destinations each. It sends one supported book twice, syncs metadata and deletes it. It compares paths, core book and drive fields, and the file lists after transfer and removal. Calibre mounts each folder destination independently. On the Sony PRS-T1, Bindery allocates card IDs immediately, supports thumbnails on the simulated second card and removes orphaned thumbnails.

These tests exercise virtual storage, simulated MTP devices and wireless loopback peers. They cannot verify physical USB detection, ejection or firmware behavior after disconnect.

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

Normal `cargo test` runs the recorded driver cases and skips the five tests that need external programs. The workflow runs all five and fails if an executable is missing. It checks each Linux archive against its pinned SHA-512 digest before extraction. When updating the reference version, verify the digest against the upstream release, review any changed output and retain a separate legacy migration case.

## Limits

Opening a legacy library upgrades its database in place. Keep a full copy before migrating. Passing this gate establishes the specific read and edit paths above. It does not establish that every older release can perform every operation on a newer schema. An OPF rebuild alone cannot recover all database settings, including saved searches and per-book conversion options. Physical reader firmware and real USB or wireless transfers require separate testing.
