# Calibre Rune for Windows x64

Extract the ZIP and open **calibre-rune.exe**. Choose **Create library** for a new collection or **Open library** for a folder containing a calibre database. The archive includes the native desktop and license notices.

## Build

From the repository root on a host with Rust's Windows GNU target and MinGW-w64, run the following.

```sh
python3 rust/package_windows.py --output /path/to/Calibre-Rune-Standalone-Windows-x64.zip
```

On a Windows machine with the Rust MSVC target and Visual Studio C++ build tools, use `py -3 rust/package_windows.py --target x86_64-pc-windows-msvc`. The packager verifies the resulting PE32+ executable and ZIP contents.

## Reader verification

The packaged wireless check uses a disposable stock calibre library and an independent reader client. It checks that the desktop accepts the reader, updates a library column and returns the expected book bytes. Pass the directory containing the stock calibre executables as the reference. Physical reader coverage is documented in the [device report](devices/README.md).

```powershell
py -3 rust/devices/tests/packaged_wireless_sync.py rust/dist/Standalone/Windows/Calibre-Rune-Standalone-Windows-x64.zip --reference 'C:\Program Files\Calibre2'
```
