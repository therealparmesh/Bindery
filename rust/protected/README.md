# Purchased-Book Import

`bindery-protected` powers **Import purchased** in Bindery. It unlocks locally stored ebooks in a temporary file using your own exported key or password file, then adds the readable copy to your library while leaving the original file untouched. Closing the panel or switching libraries clears the key selection from memory.

---

## Supported Formats & Key Inputs

| Format / Source | Required Key or Password Input |
| --- | --- |
| **Kobo Desktop or mounted Kobo** | Select the Kobo Desktop folder or mounted reader. Clear titles import directly; protected titles use your exported Kobo account key (raw, hex, or base64). |
| **Adobe Digital Editions EPUB** | Exported RSA private key (DER or PEM). Handles ordinary and hardened ADEPT keys, compressed/uncompressed resources, and font obfuscation. |
| **Barnes & Noble (NOOK) EPUB** | Exported base64 PassHash key. |
| **Kindle / Mobipocket (MOBI, AZW, KF8, Print Replica)** | Text file containing the registered 8- or 10-character Mobipocket PID for type-2 PID-bound books. |
| **Kindle KFX-ZIP (`.kfx-zip`)** | Text file containing the registered device DSN (and optional 40-character account secret) for `VoucherEnvelope@1.0`–`28.0` (`PIDv3`) plain or LZMA `DrmIon` pages. |
| **Standard Password-Protected PDF** | UTF-8 text file containing the document password (RC4, AES-128, and AES-256). |
| **Adobe ADEPT & NOOK PDF (`/EBX_HANDLER`)** | Exported Adobe RSA private key (DER/PEM, ordinary or hardened) or NOOK base64 PassHash key. |
| **Legacy eReader PDB** | 8-byte raw/hex key file, or a text file with `Name:CardLast8` (or two lines), unlocking v259/v260/v272 `PNRdPPrs`/`PDctPPrs` books into `.pmlz`. |

---

## Kobo Library Import

When pointing to a Kobo Desktop directory or mounted Kobo reader, Bindery reads the local database to list titles, authors, series, and download status. You can import individual books or all downloaded titles, and choose how to handle existing library editions:

- **Skip** matching titles
- **Attach EPUB** to a matching record that doesn't have one yet
- **Create a new book**

Any per-book errors are reported individually in the import summary without stopping the rest of the batch.

---

## Scope & Testing

- **Out of scope:** Legacy Amazon Topaz (excluded globally), four-digit `kfxtables` KFX versions, and automatic key harvesting from third-party vendor apps. Use normal **Add books** to store any unsupported file as-is.
- **Reference:** Based on [noDRM/DeDRM_tools (`7379b45`)](https://github.com/noDRM/DeDRM_tools/tree/7379b453199ed1ba91bf3a4ce4875d5ed3c309a9).

The test suite uses synthetic books and test-only credentials. It checks recovered content and wrong-key handling for Kobo, RSA and PassHash EPUB, password and EBX PDF, PID-bound MOBI, KFX voucher v1, and eReader v259. The catalogue suite also checks repeat imports and the library state after a rejected key.

```sh
cargo test --locked --manifest-path rust/protected/Cargo.toml
```
