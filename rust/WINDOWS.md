# Windows x64

## Run the companion ZIP

Extract the entire [Windows x64 companion archive](dist/Calibre-Rune-Windows-x64.zip) to a folder and open `calibre-rune.cmd`. Install the **64-bit Windows release of calibre 9.20.0** on the same computer. The launcher checks that version before opening the desktop. The ZIP supplies the Rune desktop, four Rust helpers, the patched calibre source, the compiled desktop forms and the compiled content-server interface.

The launchers use `%ProgramFiles%\Calibre2` by default. To select a different installation or a particular library, run the following in PowerShell from the extracted folder.

```powershell
$env:CALIBRE_BIN_DIR = 'D:\Programs\Calibre2'
.\calibre-compat.cmd calibredb --version
.\calibre-rune.cmd --library 'D:\Books\Calibre Library'
```

Move the extracted folder as a unit. Calibre continues to use its normal settings and library directories.

## Rebuild the companion

From the repository root, use Python 3, RapydScript-NG 0.8.7 on the build PATH, and a host-runnable 9.20.0 `calibre-debug` to compile the platform-independent forms and web resources. The script builds all five stripped release executables from the locked manifests and verifies each Windows x64 image and the finished ZIP. Supply a new output filename for a second build.

For a macOS host with Node.js, the Rust `x86_64-pc-windows-gnu` target and MinGW-w64 toolchain, this builds with a temporary local copy of the web compiler.

```sh
compiler_dir=$(mktemp -d)
npm install --prefix "$compiler_dir" --ignore-scripts --no-audit --no-fund rapydscript-ng@0.8.7
PATH="$compiler_dir/node_modules/.bin:$PATH" python3 rust/package_windows.py '/path/to/calibre.app/Contents/MacOS/calibre-debug' --output '/path/to/Calibre-Rune-Windows-x64.zip'
```

On Windows with a native x64 MSVC Rust toolchain and build tools:

```powershell
py -3 rust/package_windows.py "$env:ProgramFiles\Calibre2\calibre-debug.exe" --target x86_64-pc-windows-msvc --output .\Calibre-Rune-Windows-x64.zip
```

The cross-built GNU release was inspected on macOS. The MSVC recipe, running the GUI on Windows and physical device transfers still need native testing.

## Run directly from a source checkout

Use a writable checkout of this repository, the 64-bit calibre **9.20.0** installation, and a Rust toolchain with a working C/C++ linker for Windows. The Rune executable and its helpers were cross-compiled and linked with Rust 1.100 and MinGW-w64. Launching the window, rendering and physical device transfers still need testing on Windows.

Open PowerShell in the repository root. Adjust the calibre directory if your installation is elsewhere. The commands use the current shell's environment.

```powershell
$env:CALIBRE_BIN_DIR = Join-Path $env:ProgramFiles 'Calibre2'
$debug = Join-Path $env:CALIBRE_BIN_DIR 'calibre-debug.exe'
$version = & $debug --version
if ($LASTEXITCODE -ne 0 -or $version -notmatch '^calibre-debug(?:\.exe)? \(calibre 9\.20(?:\.0)?\)$') {
    throw "Expected the calibre 9.20.0 installation, got $version"
}

$env:CALIBRE_DEVELOP_FROM = (Resolve-Path '.\src').Path
$env:CALIBRE_RUNE_BUILTINS_ONLY = '1'
$env:CALIBRE_IGNORE_CUSTOM_PLUGINS = '1'
$env:CALIBRE_NO_LIVE_MODULES = '1'
$env:CARGO_TARGET_DIR = Join-Path (Resolve-Path '.\rust\desktop').Path 'target'

foreach ($crate in 'desktop', 'app', 'devices', 'palmdoc') {
    cargo build --locked --manifest-path ".\rust\$crate\Cargo.toml"
    if ($LASTEXITCODE -ne 0) { throw "Building $crate failed" }
}
cargo build --locked --manifest-path '.\rust\textile-punctuation\Cargo.toml' --no-default-features --bin calibre-textile
if ($LASTEXITCODE -ne 0) { throw 'Building the Textile helper failed' }

$env:CALIBRE_FORCE_BUILD_UI_FORMS = '1'
& $debug -c "import os; from calibre.build_forms import build_forms; build_forms(os.environ['CALIBRE_DEVELOP_FROM'], check_icons=False)"
if ($LASTEXITCODE -ne 0) { throw 'Building the compatibility dialogs failed' }
Remove-Item Env:CALIBRE_FORCE_BUILD_UI_FORMS
& $debug -c 'from calibre.utils.rapydscript import compile_srv; compile_srv()'
if ($LASTEXITCODE -ne 0) { throw 'Building the content-server resources failed' }

$bin = Join-Path $env:CARGO_TARGET_DIR 'debug'
& (Join-Path $bin 'calibre-compat.exe') calibredb --version
if ($LASTEXITCODE -ne 0) { throw 'The compatibility runtime check failed' }
& (Join-Path $bin 'calibre-rune.exe')
```

To select an existing library at launch, append `--library 'C:\Books\Calibre Library'` to the last command. The shared output directory lets the desktop find the PalmDOC and Textile helpers alongside its executable. Windows device access uses calibre's Windows driver and MTP backends. The standalone Rust device scanner reads Linux sysfs.
