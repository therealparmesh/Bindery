# Calibre Rune for Linux

Extract the archive for your CPU and open `calibre-rune`. Choose **Create library** or **Open library**. Linux needs an X11 or Wayland session, a graphics driver, D-Bus and the usual desktop runtime libraries. USB access depends on device permissions and the connection mode selected on the reader.

## Build

On a native Debian build host, install Rust, a C/C++ compiler, pkg-config and development headers for Wayland, X11/xkbcommon, libudev and D-Bus. For ARM64 run the following from the repository root. For x86-64, substitute `x86_64-unknown-linux-gnu`.

```sh
python3 rust/package_linux.py --target aarch64-unknown-linux-gnu
```

The packager checks the executable's architecture and includes the licenses. To use an existing target build, specify `--bin-dir /path/to/target/release`.

## Verify

Run the archive in a disposable Debian container with a virtual display. The check verifies the executable inventory, linked libraries, notices, window title and rendered pixels.

```sh
docker build --platform linux/arm64 -t calibre-rune-linux-test - < rust/parity/linux-standalone.Dockerfile
docker run --rm --platform linux/arm64 \
  -v "$PWD/rust/dist/Standalone/Linux/calibre-rune-standalone-linux-aarch64.tar.gz:/release.tar.gz:ro" \
  -v "$PWD/rust/parity/linux_standalone.sh:/check.sh:ro" \
  calibre-rune-linux-test sh /check.sh /release.tar.gz
```

The wireless protocol and reader-specific results are recorded in the [device report](devices/README.md).
