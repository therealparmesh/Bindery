# Standalone Linux application

Find the archive in `rust/dist/Standalone/Linux/`, extract it, change into its directory, and run `./calibre-rune` from an X11 or Wayland desktop session. Run `./calibre-cli --list-tools` to list the installed commands. The command names in the directory are symlinks to that executable. Desktop and command-line features run inside the native Rust binaries.

```sh
tar -xzf calibre-rune-standalone-linux-aarch64.tar.gz
cd calibre-rune-standalone-linux-aarch64
./calibre-rune
```

The ARM64 build targets 64-bit GNU/Linux. The desktop uses system graphics and font libraries, a Vulkan/OpenGL-capable driver, and the session's X11 or Wayland connection. On Debian these are normally present in a desktop installation. X11 sessions need the X11, Xcursor, X11-XCB and XInput runtime libraries. Access to a physical USB device also depends on the user's device permissions and the reader's connection mode.

## Build

On a native Debian ARM64 build host, install a recent Rust toolchain, a C/C++ compiler, pkg-config and development headers for Wayland, X11/xkbcommon, libudev and D-Bus. From the repository root:

```sh
python3 rust/package_linux.py --target aarch64-unknown-linux-gnu
```

The packaging command builds the desktop and CLI using their checked-in Cargo locks, verifies that both files are Linux ELF binaries for the requested CPU, and creates `rust/dist/Standalone/Linux/calibre-rune-standalone-linux-aarch64.tar.gz`. When using a cross compiler, supply the target's compiler and pkg-config sysroot through Cargo's normal environment variables. To package an existing build, add `--bin-dir /path/to/target/release`. Python is used by the packager on the build host.

## Verification

Run the release checks with a new library and a virtual display using `rust/parity/linux_standalone.sh`. It checks shared library dependencies, the installed notices, conversion from TXT to EPUB and back, adding and tagging a book, catalogue search, USB discovery, byte-for-byte transfers to simulated reader and card storage, local-only SMTP failure with Maildir storage, the OPDS feed and an exact download, and the title and rendered pixels of the Rune window on a software-rendered X11 session. Physical readers and a Wayland display require separate testing.

To reproduce on Docker with the standalone archive as the only application input, run the following from the repository root. The test image uses Debian's Xvfb and Mesa software Vulkan driver.

```sh
docker build --platform linux/arm64 -t calibre-rune-linux-test - < rust/parity/linux-standalone.Dockerfile
docker run --rm --platform linux/arm64 \
  -v "$PWD/rust/dist/Standalone/Linux/calibre-rune-standalone-linux-aarch64.tar.gz:/release.tar.gz:ro" \
  -v "$PWD/rust/parity/linux_standalone.sh:/check.sh:ro" \
  calibre-rune-linux-test sh /check.sh /release.tar.gz
```

The published ARM64 archive passed these checks on Debian 12.15. Its SHA-256 is `da632c0b0a111cad5abff6a8e1d4543a2ff9753eb612a4922deedb83bdd1d7c6`. A separate test used the same release to create and reopen email preferences in the visible desktop and deliver an EPUB to a local SMTP relay.
