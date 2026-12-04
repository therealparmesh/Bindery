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

The Windows GNU binaries were cross-built on macOS. Using Wine 11, the packaged CLI imported an EPUB, edited its metadata, exported it and restored a removed book. The packaged desktop opened a visible 1100 × 720 window under Wine. Testing on a Windows PC with physical USB readers remains open.
