# Windows x64

Extract the [standalone Windows archive](dist/Standalone/Windows/Calibre-Rune-Standalone-Windows-x64.zip) and open `calibre-rune.exe`. The archive contains the Rune desktop, the native command-line application and third-party license notices. Both executables run from the extracted folder. Calibre, Python and Qt are unnecessary.

From PowerShell in the extracted directory, run:

```powershell
.\calibre-rune.exe --library 'D:\Books\Calibre Library'
.\calibre-cli.exe --list-tools
.\calibre-cli.exe ebook-convert 'D:\Books\Source.epub' 'D:\Books\Converted.azw3'
```

## Rebuild

From the repository root on a host with Rust's `x86_64-pc-windows-gnu` toolchain target and MinGW-w64, run the following:

```sh
python3 rust/package_windows.py --output /path/to/Calibre-Rune-Standalone-Windows-x64.zip
```

The build script uses the two locked Cargo manifests and checks both resulting PE32+ images and the ZIP. Python is used only to build the archive. On Windows with the native MSVC Rust toolchain and Visual Studio C++ build tools, use `py -3 rust/package_windows.py --target x86_64-pc-windows-msvc`.

## Windows verification

These checks ran on the Windows x64 executables under Wine. The packaged desktop paired with an independent SmartDevice client, copied its read flag into a custom library column and returned the exact newer book bytes at the client's original path. The repair settings were exercised in a visible 1100 × 720 window, including saving and clearing a disposable Google Books key.

The packaged CLI imported a generated Adobe EPUB with its supplied test key, edited and exported library metadata, restored a removed book and created a cover in a Kindle file. Live edition repair saved the verified ISBN and cover while preserving the original EPUB.

To repeat the wireless check on a Windows machine with Python installed for testing, run this from the source checkout. The test creates a temporary library and uses a loopback connection.

```powershell
py -3 rust/devices/tests/packaged_wireless_sync.py rust/dist/Standalone/Windows/Calibre-Rune-Standalone-Windows-x64.zip
```

The Windows mounted-device resolver passed eight stock calibre 9.20 volume and USB ancestry examples. The Windows device-send code also matched the stock driver in 16 metadata and cover cases, including EPUB, Kindle and DOCX copies, with the source library files preserved. Testing on a Windows PC with physical USB readers remains open.

When extracting an EPUB or KEPUB over an existing folder, Rune asks Windows to recycle the previous folder as one item. If the Recycle Bin is unavailable, it retains the prior contents beside the output and prints their location. The fresh extraction contains only the book files.
