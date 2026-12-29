#![forbid(unsafe_code)]

mod notices;
mod tar;

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const LINUX_README: &str = "\
# Bindery for Linux

Extract the archive for your CPU and launch `./bindery`. Choose **Open library** to select a folder containing `metadata.db`, or **Create library** to start fresh.

Requires an X11 or Wayland session, a graphics driver, D-Bus, and standard desktop runtime libraries.

If you downloaded the optional local repair model, you can remove it from **Repair settings…** or delete `~/.cache/bindery/models` (or `$XDG_CACHE_HOME/bindery/models`) when uninstalling.
";

const LINUX_DESKTOP_ENTRY: &str = "\
[Desktop Entry]
Type=Application
Name=Bindery
Comment=Ebook library manager
Exec=bindery %U
Icon=bindery
Terminal=false
Categories=Office;Literature;
MimeType=application/epub+zip;application/pdf;application/x-mobipocket-ebook;application/vnd.amazon.mobi8-ebook;application/x-mobi8-ebook;application/x-mobi10-ebook;application/x-mobipocket-subscription;application/x-palm-database;application/vnd.palm;application/ereader;application/x-ms-reader;application/oebps-package+xml;application/x-fictionbook+xml;text/fb2+xml;application/vnd.comicbook+zip;application/x-cbz;application/vnd.openxmlformats-officedocument.wordprocessingml.document;application/vnd.ms-word.document.macroenabled.12;application/vnd.openxmlformats-officedocument.presentationml.presentation;application/vnd.oasis.opendocument.text;application/rtf;text/rtf;text/plain;text/html;application/xhtml+xml;text/markdown;text/x-markdown;text/x-rst;text/asciidoc;text/x-tex;application/x-latex;text/org;x-scheme-handler/calibre;
";

fn windows_readme(arch: &str) -> String {
    format!(
        "\
Bindery for Windows {arch}

Extract the archive and open bindery.exe. Choose Open library to use an
existing library, or Create library to start a new collection.

If you downloaded the optional local repair model, you can remove it from
Repair settings or delete %LOCALAPPDATA%\\bindery\\models when uninstalling.
"
    )
}

const MACOS_INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>Bindery</string>
	<key>CFBundleDocumentTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeExtensions</key>
			<array>
				<string>azw</string>
				<string>azw3</string>
				<string>azw4</string>
				<string>cbz</string>
				<string>epub</string>
				<string>epub3</string>
				<string>fb2</string>
				<string>fbz</string>
				<string>htmlz</string>
				<string>kepub</string>
				<string>kfx</string>
				<string>kfx-zip</string>
				<string>lit</string>
				<string>mobi</string>
				<string>oeb</string>
				<string>oebzip</string>
				<string>opf</string>
				<string>pdb</string>
				<string>pmlz</string>
				<string>pobi</string>
				<string>prc</string>
				<string>rb</string>
				<string>tcr</string>
				<string>txtz</string>
				<string>updb</string>
			</array>
			<key>CFBundleTypeName</key>
			<string>Ebook</string>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
		</dict>
		<dict>
			<key>CFBundleTypeExtensions</key>
			<array>
				<string>adoc</string>
				<string>asciidoc</string>
				<string>docm</string>
				<string>docx</string>
				<string>htm</string>
				<string>html</string>
				<string>latex</string>
				<string>markdown</string>
				<string>md</string>
				<string>odt</string>
				<string>org</string>
				<string>pdf</string>
				<string>pptx</string>
				<string>rst</string>
				<string>rtf</string>
				<string>shtm</string>
				<string>shtml</string>
				<string>tex</string>
				<string>text</string>
				<string>txt</string>
				<string>typ</string>
				<string>typst</string>
				<string>xhtm</string>
				<string>xhtml</string>
				<string>zip</string>
			</array>
			<key>CFBundleTypeName</key>
			<string>Document</string>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>LSHandlerRank</key>
			<string>Alternate</string>
		</dict>
	</array>
	<key>CFBundleExecutable</key>
	<string>bindery</string>
	<key>CFBundleIconFile</key>
	<string>bindery.icns</string>
	<key>CFBundleIdentifier</key>
	<string>io.github.therealparmesh.bindery</string>
	<key>CFBundleName</key>
	<string>Bindery</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>0.0.1</string>
	<key>CFBundleURLTypes</key>
	<array>
		<dict>
			<key>CFBundleTypeRole</key>
			<string>Viewer</string>
			<key>CFBundleURLName</key>
			<string>com.calibre-ebook.calibre-url</string>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>calibre</string>
			</array>
		</dict>
	</array>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.productivity</string>
	<key>LSMinimumSystemVersion</key>
	<string>14.0.0</string>
	<key>NSBonjourServices</key>
	<array>
		<string>_calibresmartdeviceapp._tcp</string>
	</array>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSLocalNetworkUsageDescription</key>
	<string>Discover and transfer books to your wireless ebook reader.</string>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
</dict>
</plist>
"#;

fn rust_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("packager must live under rust/")
        .to_path_buf()
}

fn repo_root(rust: &Path) -> PathBuf {
    rust.parent()
        .expect("rust/ must live under repo root")
        .to_path_buf()
}

fn run_checked(cmd: &mut Command, label: &str) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("failed to launch {label}: {e}"))?;
    if !status.success() {
        return Err(format!("{label} failed ({status})"));
    }
    Ok(())
}

fn build_desktop(rust: &Path, target: Option<&str>, offline: bool) -> Result<PathBuf, String> {
    let manifest = rust.join("desktop/Cargo.toml");
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| rust.join("target"));
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--locked"]);
    if offline {
        cmd.arg("--offline");
    }
    cmd.args(["--release", "--manifest-path"])
        .arg(&manifest)
        .args(["--bin", "bindery"])
        .env("CARGO_TARGET_DIR", &target_dir);
    if let Some(t) = target {
        cmd.args(["--target", t]);
    }
    cmd.env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
    run_checked(&mut cmd, "cargo build")?;
    let exe_name = if target.is_some_and(|t| t.contains("windows")) {
        "bindery.exe"
    } else {
        "bindery"
    };
    Ok(match target {
        Some(t) => target_dir.join(t).join("release").join(exe_name),
        None => target_dir.join("release").join(exe_name),
    })
}

fn check_elf(binary: &Path, arch: &str) -> Result<(), String> {
    let expected_machine: u16 = match arch {
        "aarch64" => 183,
        "x86_64" => 62,
        other => return Err(format!("unsupported Linux architecture: {other}")),
    };
    let mut f = File::open(binary).map_err(|e| format!("open {}: {e}", binary.display()))?;
    let mut header = [0u8; 20];
    f.read_exact(&mut header)
        .map_err(|e| format!("read ELF header {}: {e}", binary.display()))?;
    let machine = u16::from_le_bytes([header[18], header[19]]);
    if &header[..6] != b"\x7fELF\x02\x01" || machine != expected_machine {
        return Err(format!(
            "{} is not a 64-bit Linux {arch} executable",
            binary.display()
        ));
    }
    Ok(())
}

fn check_pe32_plus(binary: &Path, arch: &str) -> Result<(), String> {
    let expected_machine: u16 = match arch {
        "x64" => 0x8664,
        "arm64" => 0xaa64,
        other => return Err(format!("unsupported Windows architecture: {other}")),
    };
    let mut f = File::open(binary).map_err(|e| format!("open {}: {e}", binary.display()))?;
    let mut mz = [0u8; 2];
    f.read_exact(&mut mz).map_err(|e| e.to_string())?;
    if &mz != b"MZ" {
        return Err(format!(
            "expected Windows executable at {}",
            binary.display()
        ));
    }
    f.seek(SeekFrom::Start(0x3c)).map_err(|e| e.to_string())?;
    let mut off_buf = [0u8; 4];
    f.read_exact(&mut off_buf).map_err(|e| e.to_string())?;
    let pe_offset = u32::from_le_bytes(off_buf);
    f.seek(SeekFrom::Start(u64::from(pe_offset)))
        .map_err(|e| e.to_string())?;
    let mut sig = [0u8; 6];
    f.read_exact(&mut sig).map_err(|e| e.to_string())?;
    if &sig[..4] != b"PE\0\0" || u16::from_le_bytes([sig[4], sig[5]]) != expected_machine {
        return Err(format!(
            "expected Windows {arch} PE executable at {}",
            binary.display()
        ));
    }
    f.seek(SeekFrom::Current(18)).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if u16::from_le_bytes(magic) != 0x020b {
        return Err(format!("expected PE32+ executable at {}", binary.display()));
    }
    Ok(())
}

fn output_parent(path: &Path) -> Result<&Path, String> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let invalid_tail = matches!(
        bytes,
        [.., last] if std::path::is_separator(char::from(*last))
    ) || matches!(
        bytes,
        [.., sep, b'.'] if std::path::is_separator(char::from(*sep))
    );
    if invalid_tail || path.file_name().is_none() {
        return Err("invalid output path".into());
    }
    Ok(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    })
}

fn default_windows_target() -> &'static str {
    if cfg!(all(
        target_os = "windows",
        target_arch = "aarch64",
        target_env = "msvc"
    )) {
        "aarch64-pc-windows-msvc"
    } else if cfg!(all(target_os = "windows", target_env = "msvc")) {
        "x86_64-pc-windows-msvc"
    } else {
        "x86_64-pc-windows-gnu"
    }
}

fn macos_arch_for_target(target: &str) -> Result<&'static str, String> {
    match target {
        "aarch64-apple-darwin" => Ok("arm64"),
        "x86_64-apple-darwin" => Ok("x86_64"),
        other => Err(format!("unsupported macOS target: {other}")),
    }
}

// A standalone bundle ships no dylibs. Refuse unresolved @rpath references
// as well as dependencies on software installed only on the build machine.
fn check_macos_libraries(listing: &str) -> Result<(), String> {
    let mut libraries = listing
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();
    if libraries.peek().is_none() {
        return Err("otool reported no linked libraries for the macOS executable".into());
    }
    for library in libraries {
        if !library.starts_with("/System/Library/") && !library.starts_with("/usr/lib/") {
            return Err(format!("Unexpected macOS dynamic library: {library}"));
        }
    }
    Ok(())
}

fn windows_arch_for_target(target: &str) -> Result<&'static str, String> {
    match target {
        "x86_64-pc-windows-gnu" | "x86_64-pc-windows-msvc" => Ok("x64"),
        "aarch64-pc-windows-msvc" => Ok("arm64"),
        other => Err(format!("unsupported Windows target: {other}")),
    }
}

fn prepare_output_staging(output: &Path) -> Result<tempfile::TempDir, String> {
    let parent = output_parent(output)?;
    if fs::symlink_metadata(output).is_ok() {
        return Err(format!(
            "output already exists: {} (remove it or pass --output)",
            output.display()
        ));
    }
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    tempfile::tempdir_in(parent).map_err(|e| e.to_string())
}

fn linux_arch_for_target(target: &str) -> Result<&'static str, String> {
    match target {
        "aarch64-unknown-linux-gnu" => Ok("aarch64"),
        "x86_64-unknown-linux-gnu" => Ok("x86_64"),
        other => Err(format!("unsupported Linux target: {other}")),
    }
}

fn codesign_args(identity: &str) -> Vec<&str> {
    if identity == "-" {
        vec!["--force", "--sign", "-"]
    } else {
        vec![
            "--force",
            "--options",
            "runtime",
            "--timestamp",
            "--sign",
            identity,
        ]
    }
}

fn package_macos(
    rust: &Path,
    root: &Path,
    target: Option<String>,
    bin_dir: Option<PathBuf>,
    output: Option<PathBuf>,
    sign_identity: Option<String>,
    offline: bool,
) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("macOS app bundles must be built on macOS".into());
    }
    let triple = target.clone().map_or_else(notices::host_target, Ok)?;
    let arch = macos_arch_for_target(&triple)?;
    let output = output.unwrap_or_else(|| rust.join("dist/Standalone/macOS/Bindery.app"));
    let stage = prepare_output_staging(&output)?;
    let app_name = output.file_name().ok_or("invalid output bundle name")?;
    let app = stage.path().join(app_name);
    let mac = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    fs::create_dir_all(&mac).map_err(|e| e.to_string())?;
    fs::create_dir_all(&resources).map_err(|e| e.to_string())?;

    let built = match bin_dir {
        Some(dir) => dir.join("bindery"),
        None => build_desktop(rust, target.as_deref(), offline)?,
    };
    let desktop = mac.join("bindery");
    fs::copy(&built, &desktop).map_err(|e| e.to_string())?;
    run_checked(
        Command::new("lipo")
            .arg(&desktop)
            .args(["-verify_arch", arch]),
        &format!("verify macOS {arch} executable"),
    )?;
    let linked = Command::new("otool")
        .args(["-arch", arch, "-L"])
        .arg(&desktop)
        .output()
        .map_err(|e| format!("failed to run otool: {e}"))?;
    if !linked.status.success() {
        return Err(format!(
            "otool failed: {}",
            String::from_utf8_lossy(&linked.stderr)
        ));
    }
    check_macos_libraries(&String::from_utf8_lossy(&linked.stdout))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&desktop, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    let identity = sign_identity
        .or_else(|| {
            env::var("BINDERY_MACOS_SIGN_IDENTITY")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "-".to_owned());
    let sign_args = codesign_args(&identity);
    run_checked(
        Command::new("codesign").args(&sign_args).arg(&desktop),
        "codesign binary",
    )?;
    notices::write_notices(
        rust,
        &resources.join("Third-party notices.txt"),
        Some(&triple),
        offline,
    )?;
    fs::copy(root.join("LICENSE"), resources.join("LICENSE")).map_err(|e| e.to_string())?;
    fs::copy(
        rust.join("formats/assets/Inter-LICENSE.txt"),
        resources.join("Inter-LICENSE.txt"),
    )
    .map_err(|e| e.to_string())?;

    let icons = stage.path().join("bindery.iconset");
    fs::create_dir_all(&icons).map_err(|e| e.to_string())?;
    let icon_src = rust.join("desktop/assets/icon.png");
    for size in [16u32, 32, 128, 256, 512] {
        for (scale, suffix) in [(1u32, ""), (2, "@2x")] {
            let px = (size * scale).to_string();
            let dst = icons.join(format!("icon_{size}x{size}{suffix}.png"));
            let out = Command::new("sips")
                .args(["-z", &px, &px])
                .arg(&icon_src)
                .arg("--out")
                .arg(&dst)
                .output()
                .map_err(|e| format!("sips failed: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "sips failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
        }
    }
    run_checked(
        Command::new("iconutil")
            .args(["-c", "icns"])
            .arg(&icons)
            .arg("-o")
            .arg(resources.join("bindery.icns")),
        "iconutil",
    )?;
    fs::write(app.join("Contents/Info.plist"), MACOS_INFO_PLIST).map_err(|e| e.to_string())?;
    run_checked(
        Command::new("codesign").args(&sign_args).arg(&app),
        "codesign app",
    )?;
    run_checked(
        Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app),
        "codesign verify",
    )?;
    fs::rename(&app, &output).map_err(|e| e.to_string())?;
    println!("{}", output.display());
    Ok(())
}

// A second build may have published its output while this one was running.
fn publish_archive(staged: PathBuf, destination: &Path) -> Result<(), String> {
    tempfile::TempPath::try_from_path(staged)
        .and_then(|path| path.persist_noclobber(destination).map_err(|e| e.error))
        .map_err(|e| format!("Could not publish {}: {e}", destination.display()))
}

fn package_linux(
    rust: &Path,
    root: &Path,
    target: Option<String>,
    bin_dir: Option<PathBuf>,
    output: Option<PathBuf>,
    offline: bool,
) -> Result<(), String> {
    let arch = match target.as_deref() {
        Some(t) => linux_arch_for_target(t)?,
        None => {
            if !cfg!(target_os = "linux") {
                return Err("specify --target for Linux cross-packaging".into());
            }
            if cfg!(target_arch = "aarch64") {
                "aarch64"
            } else if cfg!(target_arch = "x86_64") {
                "x86_64"
            } else {
                return Err("unsupported Linux host architecture".into());
            }
        }
    };
    let folder = format!("bindery-standalone-linux-{arch}");
    let archive =
        output.unwrap_or_else(|| rust.join(format!("dist/Standalone/Linux/{folder}.tar.gz")));
    let scratch = prepare_output_staging(&archive)?;
    let binary = match bin_dir {
        Some(dir) => dir.join("bindery"),
        None => build_desktop(rust, target.as_deref(), offline)?,
    };
    check_elf(&binary, arch)?;

    let license_path = root.join("LICENSE");
    let inter_license_path = rust.join("formats/assets/Inter-LICENSE.txt");
    let icon_path = rust.join("desktop/assets/icon.png");
    let readme_path = scratch.path().join("README.md");
    let desktop_entry_path = scratch.path().join("bindery.desktop");
    let notices_path = scratch.path().join("Third-party notices.txt");
    fs::write(&readme_path, LINUX_README).map_err(|e| e.to_string())?;
    fs::write(&desktop_entry_path, LINUX_DESKTOP_ENTRY).map_err(|e| e.to_string())?;
    let target_triple = target.unwrap_or_else(|| format!("{arch}-unknown-linux-gnu"));
    notices::write_notices(rust, &notices_path, Some(&target_triple), offline)?;

    let temp_archive = scratch.path().join("package.tar.gz");
    let entries: Vec<(&Path, &str, u32)> = vec![
        (&license_path, "LICENSE", 0o644),
        (&inter_license_path, "Inter-LICENSE.txt", 0o644),
        (&icon_path, "bindery.png", 0o644),
        (&desktop_entry_path, "bindery.desktop", 0o644),
        (&readme_path, "README.md", 0o644),
        (&notices_path, "Third-party notices.txt", 0o644),
        (&binary, "bindery", 0o755),
    ];
    tar::write_tar_gz(&temp_archive, &folder, &entries).map_err(|e| e.to_string())?;
    publish_archive(temp_archive, &archive)?;
    println!("{}", archive.display());
    Ok(())
}

fn package_windows(
    rust: &Path,
    root: &Path,
    target: String,
    bin_dir: Option<PathBuf>,
    output: Option<PathBuf>,
    offline: bool,
) -> Result<(), String> {
    let arch = windows_arch_for_target(&target)?;
    let name = format!("Bindery-Standalone-Windows-{arch}");
    let output = output.unwrap_or_else(|| rust.join(format!("dist/Standalone/Windows/{name}.zip")));
    let scratch = prepare_output_staging(&output)?;
    let exe = match bin_dir {
        Some(dir) => dir.join("bindery.exe"),
        None => build_desktop(rust, Some(&target), offline)?,
    };
    check_pe32_plus(&exe, arch)?;
    let notices = scratch.path().join("Third-party notices.txt");
    notices::write_notices(rust, &notices, Some(&target), offline)?;
    let readme = scratch.path().join("README.txt");
    fs::write(&readme, windows_readme(arch).replace('\n', "\r\n")).map_err(|e| e.to_string())?;

    let archive = scratch.path().join("package.zip");
    write_zip(
        &archive,
        &[
            (
                "Inter-LICENSE.txt",
                rust.join("formats/assets/Inter-LICENSE.txt"),
            ),
            ("LICENSE", root.join("LICENSE")),
            ("README.txt", readme),
            ("Third-party notices.txt", notices),
            ("bindery.exe", exe),
        ],
    )
    .map_err(|e| e.to_string())?;
    publish_archive(archive, &output)?;
    println!("{}", output.display());
    Ok(())
}

fn write_zip(archive: &Path, entries: &[(&str, PathBuf)]) -> zip::result::ZipResult<()> {
    let mut writer = ZipWriter::new(File::create(archive)?);
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6));
    for (name, path) in entries {
        let mut file = File::open(path)?;
        writer.start_file(*name, opts)?;
        io::copy(&mut file, &mut writer)?;
    }
    drop(writer.finish()?);
    // Read every entry to EOF to verify its CRC without buffering the executable.
    let mut zip = ZipArchive::new(File::open(archive)?)?;
    for i in 0..zip.len() {
        io::copy(&mut zip.by_index(i)?, &mut io::sink())?;
    }
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Macos {
        target: Option<String>,
        bin_dir: Option<PathBuf>,
        output: Option<PathBuf>,
        sign_identity: Option<String>,
        offline: bool,
    },
    Linux {
        target: Option<String>,
        bin_dir: Option<PathBuf>,
        output: Option<PathBuf>,
        offline: bool,
    },
    Windows {
        target: String,
        bin_dir: Option<PathBuf>,
        output: Option<PathBuf>,
        offline: bool,
    },
}

fn parse_args<I>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = String>,
{
    let mut args = args.into_iter();
    let Some(cmd) = args.next() else {
        return Err(
            "usage: bindery-packager <macos|linux|windows> [--target TRIPLE] [--bin-dir DIR] [--output PATH] [--sign-identity ID] [--offline]"
                .into(),
        );
    };
    let mut target = None;
    let mut bin_dir = None;
    let mut output = None;
    let mut sign_identity = None;
    let mut offline = false;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--target" => target = Some(args.next().ok_or("missing value for --target")?),
            "--bin-dir" => {
                bin_dir = Some(PathBuf::from(
                    args.next().ok_or("missing value for --bin-dir")?,
                ))
            }
            "--output" => {
                output = Some(PathBuf::from(
                    args.next().ok_or("missing value for --output")?,
                ))
            }
            "--sign-identity" => {
                let id = args
                    .next()
                    .ok_or("missing value for --sign-identity")?
                    .trim()
                    .to_owned();
                if id.is_empty() {
                    return Err("--sign-identity cannot be empty".into());
                }
                sign_identity = Some(id);
            }
            "--offline" => offline = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    match cmd.as_str() {
        "macos" => {
            if let Some(t) = &target {
                macos_arch_for_target(t)?;
            }
            Ok(CliCommand::Macos {
                target,
                bin_dir,
                output,
                sign_identity,
                offline,
            })
        }
        "linux" => {
            if sign_identity.is_some() {
                return Err("--sign-identity is only supported for macos".into());
            }
            if let Some(t) = &target {
                linux_arch_for_target(t)?;
            }
            Ok(CliCommand::Linux {
                target,
                bin_dir,
                output,
                offline,
            })
        }
        "windows" => {
            if sign_identity.is_some() {
                return Err("--sign-identity is only supported for macos".into());
            }
            let target = target.unwrap_or_else(|| default_windows_target().into());
            windows_arch_for_target(&target)?;
            Ok(CliCommand::Windows {
                target,
                bin_dir,
                output,
                offline,
            })
        }
        other => Err(format!(
            "unknown subcommand '{other}'; expected macos, linux, or windows"
        )),
    }
}

fn run() -> Result<(), String> {
    let command = parse_args(env::args().skip(1))?;
    let rust = rust_dir();
    let root = repo_root(&rust);
    match command {
        CliCommand::Macos {
            target,
            bin_dir,
            output,
            sign_identity,
            offline,
        } => package_macos(
            &rust,
            &root,
            target,
            bin_dir,
            output,
            sign_identity,
            offline,
        ),
        CliCommand::Linux {
            target,
            bin_dir,
            output,
            offline,
        } => package_linux(&rust, &root, target, bin_dir, output, offline),
        CliCommand::Windows {
            target,
            bin_dir,
            output,
            offline,
        } => package_windows(&rust, &root, target, bin_dir, output, offline),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_validator_checks_magic_and_architecture() {
        let dir = tempfile::tempdir().unwrap();
        let arm64 = dir.path().join("arm64");
        let mut hdr = [0u8; 20];
        hdr[..6].copy_from_slice(b"\x7fELF\x02\x01");
        hdr[18..20].copy_from_slice(&183u16.to_le_bytes());
        fs::write(&arm64, hdr).unwrap();
        assert!(check_elf(&arm64, "aarch64").is_ok());
        assert!(check_elf(&arm64, "x86_64").is_err());
    }

    #[test]
    fn pe_validator_checks_pe32_plus_x64_and_arm64_headers() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app.exe");
        let mut bytes = vec![0u8; 0x90];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(b"PE\0\0");
        bytes[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[0x58..0x5a].copy_from_slice(&0x020bu16.to_le_bytes());
        fs::write(&exe, &bytes).unwrap();
        assert!(check_pe32_plus(&exe, "x64").is_ok());
        assert!(check_pe32_plus(&exe, "arm64").is_err());

        bytes[0x44..0x46].copy_from_slice(&0xaa64u16.to_le_bytes());
        fs::write(&exe, &bytes).unwrap();
        assert!(check_pe32_plus(&exe, "arm64").is_ok());
        assert!(check_pe32_plus(&exe, "x64").is_err());

        bytes[0x58..0x5a].copy_from_slice(&0x010bu16.to_le_bytes());
        fs::write(&exe, &bytes).unwrap();
        assert!(check_pe32_plus(&exe, "arm64").is_err());
    }

    #[test]
    fn output_parent_normalizes_bare_relative_filenames_to_dot() {
        assert_eq!(
            output_parent(Path::new("Bindery.app")).unwrap(),
            Path::new(".")
        );
        assert_eq!(
            output_parent(Path::new("out.tar.gz")).unwrap(),
            Path::new(".")
        );
        assert_eq!(output_parent(Path::new("out.zip")).unwrap(), Path::new("."));
        assert_eq!(
            output_parent(Path::new("dist/out.tar.gz")).unwrap(),
            Path::new("dist")
        );
        assert!(output_parent(Path::new("")).is_err());
        assert!(output_parent(Path::new("/")).is_err());
        assert!(output_parent(Path::new(".")).is_err());
        assert!(output_parent(Path::new("..")).is_err());
        assert!(output_parent(Path::new("dist/")).is_err());
        assert!(output_parent(Path::new("dist/Bindery.app/")).is_err());
        #[cfg(windows)]
        assert!(output_parent(Path::new(r"dist\")).is_err());
    }

    #[test]
    fn output_parent_rejects_trailing_curdir() {
        assert!(output_parent(Path::new("dist/.")).is_err());
        assert!(output_parent(Path::new("/.")).is_err());
        assert!(output_parent(Path::new("dist/./.")).is_err());
        #[cfg(windows)]
        assert!(output_parent(Path::new(r"dist\.")).is_err());
        assert_eq!(
            output_parent(Path::new("dist/.hidden")).unwrap(),
            Path::new("dist")
        );
        assert_eq!(
            output_parent(Path::new("dist/Bindery.")).unwrap(),
            Path::new("dist")
        );
    }

    #[test]
    fn bundled_windows_ico_has_valid_png_frames() {
        let ico = fs::read(rust_dir().join("desktop/assets/icon.ico")).unwrap();
        assert!(ico.len() >= 22);
        assert_eq!(u16::from_le_bytes([ico[0], ico[1]]), 0);
        assert_eq!(u16::from_le_bytes([ico[2], ico[3]]), 1);
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        assert!(count >= 4, "expected multi-resolution ICO frames");
        for i in 0..count {
            let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
            let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
            let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
            assert_eq!(&ico[offset..offset + 8], b"\x89PNG\r\n\x1a\n");
            assert!(offset + size <= ico.len());
        }
    }

    #[test]
    fn parse_args_honors_target_and_bin_dir_across_all_platforms() {
        let mac = parse_args(
            [
                "macos",
                "--target",
                "aarch64-apple-darwin",
                "--bin-dir",
                "prebuilt",
                "--output",
                "Bindery.app",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(
            mac,
            CliCommand::Macos {
                target: Some("aarch64-apple-darwin".into()),
                bin_dir: Some(PathBuf::from("prebuilt")),
                output: Some(PathBuf::from("Bindery.app")),
                sign_identity: None,
                offline: false,
            }
        );

        let signed_mac = parse_args(
            [
                "macos",
                "--sign-identity",
                "Developer ID Application: Example",
                "--offline",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(
            signed_mac,
            CliCommand::Macos {
                target: None,
                bin_dir: None,
                output: None,
                sign_identity: Some("Developer ID Application: Example".into()),
                offline: true,
            }
        );
        assert!(
            parse_args(
                ["linux", "--sign-identity", "Developer ID"]
                    .into_iter()
                    .map(str::to_owned)
            )
            .is_err()
        );

        let win = parse_args(
            [
                "windows",
                "--target",
                "x86_64-pc-windows-msvc",
                "--bin-dir",
                "win-bin",
                "--output",
                "out.zip",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(
            win,
            CliCommand::Windows {
                target: "x86_64-pc-windows-msvc".into(),
                bin_dir: Some(PathBuf::from("win-bin")),
                output: Some(PathBuf::from("out.zip")),
                offline: false,
            }
        );

        // Unsupported target triple fails clearly instead of being silently ignored.
        let bad_mac = parse_args(
            ["macos", "--target", "x86_64-unknown-linux-gnu"]
                .into_iter()
                .map(str::to_owned),
        );
        assert!(bad_mac.unwrap_err().contains("unsupported macOS target"));

        let win_arm = parse_args(
            ["windows", "--target", "aarch64-pc-windows-msvc"]
                .into_iter()
                .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(
            win_arm,
            CliCommand::Windows {
                target: "aarch64-pc-windows-msvc".into(),
                bin_dir: None,
                output: None,
                offline: false,
            }
        );

        let bad_win = parse_args(
            ["windows", "--target", "aarch64-unknown-linux-gnu"]
                .into_iter()
                .map(str::to_owned),
        );
        assert!(bad_win.unwrap_err().contains("unsupported Windows target"));

        let linux = parse_args(
            [
                "linux",
                "--target",
                "aarch64-unknown-linux-gnu",
                "--offline",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .unwrap();
        assert_eq!(
            linux,
            CliCommand::Linux {
                target: Some("aarch64-unknown-linux-gnu".into()),
                bin_dir: None,
                output: None,
                offline: true,
            }
        );

        let bad_linux = parse_args(
            ["linux", "--target", "x86_64-apple-darwin"]
                .into_iter()
                .map(str::to_owned),
        );
        assert!(bad_linux.unwrap_err().contains("unsupported Linux target"));
    }

    #[test]
    fn archives_require_every_input_and_preserve_concurrent_output() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("stage.zip");
        let output = dir.path().join("out.zip");
        let exe = dir.path().join("bindery.exe");
        let entries = [("bindery.exe", exe.clone())];
        assert!(write_zip(&staged, &entries).is_err());
        fs::write(&exe, b"application").unwrap();
        write_zip(&staged, &entries).unwrap();
        fs::write(&output, b"another build").unwrap();
        assert!(publish_archive(staged, &output).is_err());
        assert_eq!(fs::read(output).unwrap(), b"another build");
    }

    #[test]
    fn package_linux_refuses_to_overwrite_existing_output() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("bindery.tar.gz");
        fs::write(&existing, b"existing").unwrap();
        let err = package_linux(
            dir.path(),
            dir.path(),
            Some("x86_64-unknown-linux-gnu".into()),
            Some(dir.path().to_path_buf()),
            Some(existing.clone()),
            false,
        )
        .unwrap_err();
        assert!(err.contains("output already exists"));
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
    }

    #[test]
    fn package_commands_validate_output_path_before_exists_and_refuse_dangling_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        for invalid in ["/", ".", "..", "dist/."] {
            let err = package_linux(
                dir.path(),
                dir.path(),
                Some("x86_64-unknown-linux-gnu".into()),
                Some(dir.path().to_path_buf()),
                Some(PathBuf::from(invalid)),
                false,
            )
            .unwrap_err();
            assert_eq!(err, "invalid output path");

            let err = package_windows(
                dir.path(),
                dir.path(),
                "x86_64-pc-windows-gnu".into(),
                Some(dir.path().to_path_buf()),
                Some(PathBuf::from(invalid)),
                false,
            )
            .unwrap_err();
            assert_eq!(err, "invalid output path");

            if cfg!(target_os = "macos") {
                let err = package_macos(
                    dir.path(),
                    dir.path(),
                    Some("aarch64-apple-darwin".into()),
                    Some(dir.path().to_path_buf()),
                    Some(PathBuf::from(invalid)),
                    None,
                    false,
                )
                .unwrap_err();
                assert_eq!(err, "invalid output path");
            }
        }

        #[cfg(unix)]
        {
            let dangling = dir.path().join("dangling-output");
            std::os::unix::fs::symlink(dir.path().join("does-not-exist"), &dangling).unwrap();

            let err = package_linux(
                dir.path(),
                dir.path(),
                Some("x86_64-unknown-linux-gnu".into()),
                Some(dir.path().to_path_buf()),
                Some(dangling.clone()),
                false,
            )
            .unwrap_err();
            assert!(err.contains("output already exists"));

            let err = package_windows(
                dir.path(),
                dir.path(),
                "x86_64-pc-windows-gnu".into(),
                Some(dir.path().to_path_buf()),
                Some(dangling.clone()),
                false,
            )
            .unwrap_err();
            assert!(err.contains("output already exists"));

            if cfg!(target_os = "macos") {
                let err = package_macos(
                    dir.path(),
                    dir.path(),
                    Some("aarch64-apple-darwin".into()),
                    Some(dir.path().to_path_buf()),
                    Some(dangling.clone()),
                    None,
                    false,
                )
                .unwrap_err();
                assert!(err.contains("output already exists"));
            }

            assert!(fs::symlink_metadata(&dangling).is_ok());
        }
    }

    #[test]
    fn standalone_macos_requires_system_libraries() {
        let system = "Bindery.app/Contents/MacOS/bindery:\n\
                      \t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\n\
                      \t/System/Library/Frameworks/CoreMedia.framework/Versions/A/CoreMedia";
        check_macos_libraries(system).unwrap();
        for library in [
            "@rpath/libswiftCoreMedia.dylib",
            "/opt/homebrew/lib/libextra.dylib",
        ] {
            let error = check_macos_libraries(&format!("{system}\n\t{library}")).unwrap_err();
            assert!(error.contains(library));
        }
        assert!(check_macos_libraries("bindery:\n").is_err());
    }

    #[test]
    fn macos_info_plist_and_codesign_args_are_valid() {
        assert_eq!(codesign_args("-"), vec!["--force", "--sign", "-"]);
        assert_eq!(
            codesign_args("Developer ID Application: Bindery"),
            vec![
                "--force",
                "--options",
                "runtime",
                "--timestamp",
                "--sign",
                "Developer ID Application: Bindery"
            ]
        );
        assert!(
            MACOS_INFO_PLIST.contains("<string>io.github.therealparmesh.bindery</string>"),
            "missing reverse-DNS CFBundleIdentifier"
        );
        let desktop_toml = fs::read_to_string(rust_dir().join("desktop/Cargo.toml")).unwrap();
        let desktop_version = desktop_toml
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("version = \"")
                    .and_then(|rest| rest.strip_suffix('"'))
            })
            .expect("version in desktop/Cargo.toml");
        assert!(
            MACOS_INFO_PLIST.contains(&format!(
                "<key>CFBundleShortVersionString</key>\n\t<string>{desktop_version}</string>"
            )),
            "MACOS_INFO_PLIST CFBundleShortVersionString must match desktop/Cargo.toml ({desktop_version})"
        );
        for ext in [
            "adoc", "asciidoc", "azw", "azw3", "azw4", "cbz", "docm", "docx", "epub", "epub3",
            "fb2", "fbz", "htm", "html", "htmlz", "kepub", "kfx", "kfx-zip", "latex", "lit",
            "markdown", "md", "mobi", "odt", "oeb", "oebzip", "opf", "org", "pdb", "pdf", "pmlz",
            "pobi", "pptx", "prc", "rb", "rst", "rtf", "shtm", "shtml", "tcr", "tex", "text",
            "txt", "txtz", "typ", "typst", "updb", "xhtm", "xhtml", "zip",
        ] {
            let tag = format!("<string>{ext}</string>");
            assert_eq!(
                MACOS_INFO_PLIST.matches(&tag).count(),
                1,
                "CFBundleDocumentTypes must list extension {ext} exactly once"
            );
        }
        assert!(
            MACOS_INFO_PLIST
                .contains("<key>LSMinimumSystemVersion</key>\n\t<string>14.0.0</string>")
        );
        assert!(MACOS_INFO_PLIST.contains(
            "<key>LSApplicationCategoryType</key>\n\t<string>public.app-category.productivity</string>"
        ));
        assert!(
            MACOS_INFO_PLIST.contains("<key>NSSupportsAutomaticGraphicsSwitching</key>\n\t<true/>")
        );
        assert!(MACOS_INFO_PLIST.contains("<key>CFBundleURLTypes</key>"));
        assert!(MACOS_INFO_PLIST.contains(
            "<key>CFBundleURLName</key>\n\t\t\t<string>com.calibre-ebook.calibre-url</string>"
        ));
        assert!(MACOS_INFO_PLIST.contains("<string>calibre</string>"));
        #[cfg(target_os = "macos")]
        {
            let dir = tempfile::tempdir().unwrap();
            let plist = dir.path().join("Info.plist");
            fs::write(&plist, MACOS_INFO_PLIST).unwrap();
            let status = Command::new("plutil")
                .args(["-lint", "-s"])
                .arg(&plist)
                .status()
                .unwrap();
            assert!(status.success(), "plutil -lint failed on MACOS_INFO_PLIST");
        }
    }

    #[test]
    fn linux_desktop_entry_lists_supported_ebook_mime_types() {
        let mime_line = LINUX_DESKTOP_ENTRY
            .lines()
            .find_map(|line| line.strip_prefix("MimeType="))
            .expect("MimeType line in LINUX_DESKTOP_ENTRY");
        assert!(
            mime_line.ends_with(';'),
            "FreeDesktop MimeType list must end with a semicolon"
        );
        let types: Vec<&str> = mime_line.split(';').filter(|s| !s.is_empty()).collect();
        let unique: std::collections::BTreeSet<&str> = types.iter().copied().collect();
        assert_eq!(
            unique.len(),
            types.len(),
            "LINUX_DESKTOP_ENTRY MimeType list must not contain duplicates"
        );
        for mime in &types {
            let Some((kind, sub)) = mime.split_once('/') else {
                panic!("invalid MIME type entry: {mime}");
            };
            assert!(
                !kind.is_empty() && !sub.is_empty() && !sub.contains('/'),
                "malformed MIME type entry: {mime}"
            );
        }
        for required in [
            "application/epub+zip",
            "application/pdf",
            "application/x-mobipocket-ebook",
            "application/vnd.amazon.mobi8-ebook",
            "application/x-mobi8-ebook",
            "application/x-mobi10-ebook",
            "application/x-mobipocket-subscription",
            "application/x-palm-database",
            "application/vnd.palm",
            "application/ereader",
            "application/x-ms-reader",
            "application/oebps-package+xml",
            "application/x-fictionbook+xml",
            "text/fb2+xml",
            "application/vnd.comicbook+zip",
            "application/x-cbz",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.ms-word.document.macroenabled.12",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/vnd.oasis.opendocument.text",
            "application/rtf",
            "text/rtf",
            "text/plain",
            "text/html",
            "application/xhtml+xml",
            "text/markdown",
            "text/x-markdown",
            "text/x-rst",
            "text/asciidoc",
            "text/x-tex",
            "application/x-latex",
            "text/org",
            "x-scheme-handler/calibre",
        ] {
            assert!(
                types.contains(&required),
                "missing MIME type {required} in LINUX_DESKTOP_ENTRY"
            );
        }
    }

    #[test]
    fn linux_desktop_entry_uses_uri_exec_for_calibre_scheme_handler() {
        let exec_line = LINUX_DESKTOP_ENTRY
            .lines()
            .find(|line| line.starts_with("Exec="))
            .expect("Exec line in LINUX_DESKTOP_ENTRY");
        assert_eq!(
            exec_line, "Exec=bindery %U",
            "x-scheme-handler/calibre requires %U in Exec so launchers pass calibre:// URIs"
        );
    }
}
