# Building for Linux

Use a writable build directory, a native Rust toolchain, a C/C++ compiler, pkg-config, and the Wayland and xkbcommon development packages. Install the system dependencies for the matching official calibre distribution, including its Qt WebEngine dependencies. On Debian 13 ARM64 the build and headless checks used Mesa Vulkan, OpenGL/EGL, X11/xcb, xkbcommon, xkbfile, NSS, ALSA and D-Bus libraries. Desktop use requires an X11 or Wayland session.

Download the [calibre 9.20.0 Linux release](https://github.com/kovidgoyal/calibre/releases/tag/v9.20.0) for your CPU and check the checksum published with that asset. The Linux ARM64 archive used here had SHA-256 `6c4edc6946a2582281a8759e40b156ae22cf53de357acfc5d8c989205a98661b`. Unpack it with its directory structure intact.

From the repository root, run the following as a regular user. Replace the paths with the unpacked runtime and a new output directory.

```sh
python3 rust/package_linux.py /path/to/calibre-9.20.0 --output "/path/to/Calibre Rune"
"/path/to/Calibre Rune/calibre-rune"
```

The packager builds the Rune desktop, compatibility CLI, Linux USB scanner, PalmDOC codec and Textile helper using the checked-in Cargo locks. It compiles the calibre UI forms and Content server interface, then copies the runtime, application sources and helpers into the output directory. The folder can move as a unit. Its launchers resolve paths next to themselves. The command-line entry point accepts a calibre tool name, for example `"./Calibre Rune/calibre-compat" calibredb --version`.

For an existing native or cross build, `--bin-dir PATH` accepts the five named Linux executables in one directory. The packaging step must run on a Linux system that can execute the selected calibre runtime. The official ARM64 build of calibre 9.20.0 requires glibc 2.38 or newer.

The [device test instructions](devices/README.md) cover temporary libraries, driver registration, Linux USB descriptors and the full wireless protocol fixture.

The local ARM64 package was exercised on Debian 13 with an unprivileged account and a fresh configuration after moving the installation. Checks opened the Rune bookstore screen, ran the compatibility CLI, followed both device controls, and completed the wireless protocol fixture using only loopback. With package sources and assets read-only, the standalone Content server served its compiled homepage and returned a valid OPDS Atom catalog for a temporary library. Its four helper binaries were built on Linux. The Rune executable was cross-compiled for aarch64 GNU/Linux after a native build hit the Docker VM’s 2 GB memory limit. Physical Linux desktop sessions, hardware readers and other CPU architectures remain unverified.
