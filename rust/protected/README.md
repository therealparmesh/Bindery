# Purchased-book import

**Import purchased books** opens local titles in a temporary file and adds the resulting format to the selected calibre library. Choose the exported key or password file for the edition. The application reads it for the operation. Closing the panel or switching libraries clears the selection.

| Source | Supported input |
| --- | --- |
| Kobo Desktop or a mounted Kobo | Select the Desktop library folder or the mounted reader. Its database supplies the titles, authors, series and local download status. Clear titles import directly. Protected titles use the supplied account key in raw, hexadecimal or base64 form. |
| Adobe Digital Editions EPUB | Choose the exported RSA private key in DER or PEM format. Supports ordinary and hardened ADEPT book keys, compressed and uncompressed resources, and embedded font obfuscation. |
| Barnes & Noble EPUB | Choose the exported base64 PassHash key. |
| Legacy Kindle or Mobipocket | Choose a text file containing the registered 8- or 10-character Mobipocket PID for the book. Supports PID-bound type-2 MOBI, AZW, KF8 and Print Replica containers. |
| Standard password-protected PDF | Choose a UTF-8 file containing the password. Reference cases exercise RC4, AES-128 and AES-256. |

For Kobo, choose titles individually or select all downloaded titles. The duplicate control offers three choices. Skip an existing edition, attach its EPUB to a matching edition that lacks that format, or create a new book. The source database and original payloads stay in place. Each failed item has its own error in the import summary.

The same operations are available in the native CLI.

```sh
calibre-import kobo-list "/path/to/Kobo"
calibre-import kobo-add "/path/to/Kobo" VOLUME_ID --with-library "/path/to/Library" --key-file "/path/to/exported-key" --duplicates format
calibredb add "Purchased book.epub" --with-library "/path/to/Library" --key-file "/path/to/exported-key.der"
calibre-import export "Purchased book.epub" "Imported.epub" --key-file "/path/to/exported-key.der"
```

Current coverage includes local, key-supplied imports. Kindle KFX, Topaz, older eReader PDBs, vendor-specific protected PDFs and automatic key discovery remain outside the implemented paths. Normal **Add books** retains the original ebook if you want to catalogue an unsupported format.

## Verification

The original reference is [DeDRM Tools revision 7379b45](https://github.com/noDRM/DeDRM_tools/tree/7379b453199ed1ba91bf3a4ce4875d5ed3c309a9). Tests generate their own titles, local database, passwords and keys. The original and native processes receive equivalent fixture books. Their comparisons inspect individual archive members, PDF pages and metadata, MOBI record bytes, and rejection of incorrect keys.

```sh
export DEDRM_REFERENCE=/path/to/pinned/DeDRM_tools
export CALIBRE_IMPORT_CLI=/path/to/calibre-cli
export PROOF_PYTHON=/path/to/python-with-pycryptodome-lxml-pypdf-cryptography
sh rust/protected/tests/replay.sh
"$PROOF_PYTHON" rust/protected/tests/library.py
```

Set `CALIBRE_IMPORT_DESKTOP` to a debug Rune executable to include the scripted desktop import. Release builds expose the native window.
