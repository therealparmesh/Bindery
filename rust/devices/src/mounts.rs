//! Match mountinfo's kernel device number to the exact USB parent in sysfs,
//! and safely eject/unmount USB mass-storage reader volumes.
#[cfg(any(target_os = "linux", all(test, unix)))]
use std::collections::BTreeSet;
#[cfg(any(target_os = "linux", all(test, unix)))]
use std::path::PathBuf;
use std::{io, path::Path, process::Command};
pub(super) mod slots;

/// Eject all mounted volumes belonging to the selected USB reader.
pub fn eject_mounted(root: &Path) -> io::Result<()> {
    if root.as_os_str().is_empty() || !root.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Mounted device path does not exist",
        ));
    }
    let readers = crate::scan_usb(false)?;
    eject_volumes(root, &readers, eject_volume)
}

fn same_mount(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn eject_volumes(
    root: &Path,
    readers: &[crate::UsbReader],
    mut eject: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let mut matches = readers
        .iter()
        .filter(|r| r.mounts.iter().any(|p| same_mount(p, root)));
    let Some(reader) = matches.next().filter(|_| matches.next().is_none()) else {
        return Err(io::Error::other(
            "Could not identify a unique USB reader for this folder. Use the system eject command.",
        ));
    };
    // Ejecting one volume can remove its siblings on the same disk.
    for path in reader
        .mounts
        .iter()
        .filter(|p| !same_mount(p, root))
        .map(std::path::PathBuf::as_path)
        .chain(std::iter::once(root))
    {
        if path.try_exists()? {
            eject(path)?;
        }
    }
    Ok(())
}

fn eject_volume(root: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let output = Command::new("diskutil").arg("eject").arg(root).output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            return Err(io::Error::other(format!("diskutil eject failed: {detail}")));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let gio = Command::new("gio").args(["mount", "-u"]).arg(root).output();
        if let Ok(out) = &gio
            && out.status.success()
        {
            return Ok(());
        }
        let udisks = Command::new("findmnt")
            .args(["-n", "-o", "SOURCE", "--mountpoint"])
            .arg(root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(|dev| {
                Command::new("udisksctl")
                    .args(["unmount", "-b", &dev])
                    .output()
            });
        if let Some(Ok(out)) = &udisks
            && out.status.success()
        {
            return Ok(());
        }
        let umount = Command::new("umount").arg(root).output();
        if let Ok(out) = &umount
            && out.status.success()
        {
            return Ok(());
        }
        let eject = Command::new("eject").arg(root).output();
        if let Ok(out) = &eject
            && out.status.success()
        {
            return Ok(());
        }
        let msg = umount
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                udisks
                    .and_then(Result::ok)
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                gio.ok()
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                eject
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "Unable to unmount or eject device".into());
        Err(io::Error::other(msg))
    }
    #[cfg(target_os = "windows")]
    {
        let drive = windows_drive_letter(root)?;
        let drive_root = format!(r"{drive}\");
        let ioctl_script = windows_ioctl_eject_script(&drive);
        let ioctl = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ioctl_script])
            .output();
        if let Ok(out) = &ioctl
            && out.status.success()
        {
            return Ok(());
        }
        // Fallback 1: Shell.Application verb (only trust it if the volume actually unmounts).
        let shell_script = format!(
            "$shell = New-Object -comObject Shell.Application; \
             $item = $shell.Namespace(17).ParseName('{drive}'); \
             if ($null -eq $item) {{ exit 1 }}; \
             $item.InvokeVerb('Eject')"
        );
        let ps = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &shell_script])
            .output();
        if let Ok(out) = &ps
            && out.status.success()
        {
            for _ in 0..20 {
                if !Path::new(&drive_root).exists() {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        // Fallback 2: language-independent mountvol /P dismount.
        let dismount = Command::new("mountvol")
            .args([drive_root.as_str(), "/P"])
            .output();
        if let Ok(out) = &dismount
            && out.status.success()
            && !Path::new(&drive_root).exists()
        {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "Failed to eject Windows volume {drive}"
        )))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = root;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Eject is not supported on this platform",
        ))
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_drive_letter(root: &Path) -> io::Result<String> {
    let raw = root.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    trimmed
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic())
        .filter(|_| trimmed.as_bytes().get(1) == Some(&b':'))
        .map(|c| format!("{}:", c.to_ascii_uppercase()))
        .ok_or_else(|| io::Error::other("Invalid Windows drive path for eject"))
}

#[cfg(any(target_os = "windows", test))]
fn windows_ioctl_eject_script(drive: &str) -> String {
    format!(
        "Add-Type -TypeDefinition @'\n\
using System;\n\
using System.Runtime.InteropServices;\n\
public static class BinderyWinEject {{\n\
    [DllImport(\"kernel32.dll\", SetLastError = true, CharSet = CharSet.Unicode)]\n\
    static extern IntPtr CreateFile(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);\n\
    [DllImport(\"kernel32.dll\", SetLastError = true)]\n\
    static extern bool DeviceIoControl(IntPtr h, uint code, byte[] inBuf, uint inSize, IntPtr outBuf, uint outSize, out uint ret, IntPtr ov);\n\
    [DllImport(\"kernel32.dll\", SetLastError = true)]\n\
    static extern bool CloseHandle(IntPtr h);\n\
    public static int Eject(string drive) {{\n\
        IntPtr h = CreateFile(@\"\\\\.\\\" + drive, 0xC0000000u, 3u, IntPtr.Zero, 3u, 0u, IntPtr.Zero);\n\
        if (h == new IntPtr(-1)) return Marshal.GetLastWin32Error();\n\
        try {{\n\
            uint ret;\n\
            if (!DeviceIoControl(h, 0x00090018u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) return Marshal.GetLastWin32Error();\n\
            if (!DeviceIoControl(h, 0x00090020u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) return Marshal.GetLastWin32Error();\n\
            byte[] allow = new byte[] {{ 0 }};\n\
            DeviceIoControl(h, 0x002D4804u, allow, 1, IntPtr.Zero, 0, out ret, IntPtr.Zero);\n\
            if (!DeviceIoControl(h, 0x002D4808u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) return Marshal.GetLastWin32Error();\n\
            return 0;\n\
        }} finally {{\n\
            CloseHandle(h);\n\
        }}\n\
    }}\n\
}}\n\
'@\n\
exit ([BinderyWinEject]::Eject('{drive}'))"
    )
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn unescape(input: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut data = Vec::new();
    let mut iter = input.bytes();
    while let Some(c) = iter.next() {
        if c == b'\\' {
            let mut value = 0u16;
            for _ in 0..3 {
                let digit = iter.next()?.checked_sub(b'0')?;
                if digit > 7 {
                    return None;
                }
                value = value * 8 + u16::from(digit);
            }
            data.push(u8::try_from(value).ok()?);
        } else {
            data.push(c)
        }
    }
    Some(std::ffi::OsString::from_vec(data).into())
}

// A second physical USB device can sit below this reader in the sysfs tree.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn owns_block(usb: &Path, node: &Path) -> bool {
    node.starts_with(usb)
        && !node
            .ancestors()
            .take_while(|p| *p != usb)
            .any(|p| p.join("idVendor").exists())
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn volumes(sysfs: &Path, blocks: &Path, mountinfo: &str) -> io::Result<Vec<PathBuf>> {
    let usb = sysfs.canonicalize()?;
    let mut paths: Vec<((u32, u32), PathBuf)> = Vec::new();
    let mut seen = BTreeSet::new();
    for line in mountinfo.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().take(6).collect();
        if fields.len() < 6 || fields[3] != "/" {
            continue;
        }
        if !fields[5].split(',').any(|opt| opt == "rw") {
            continue;
        }
        let Some((major, minor)) = fields[2].split_once(':') else {
            continue;
        };
        let (Ok(major), Ok(minor)) = (major.parse::<u32>(), minor.parse::<u32>()) else {
            continue;
        };
        let Some(path) = unescape(fields[4]).filter(|p| p.is_absolute()) else {
            continue;
        };
        if !path.is_dir()
            || !blocks
                .join(fields[2])
                .canonicalize()
                .is_ok_and(|p| owns_block(&usb, &p))
        {
            continue;
        }
        if seen.insert(path.clone()) {
            paths.push(((major, minor), path));
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(paths.into_iter().map(|(_, p)| p).collect())
}

/// PRS-T1 also advertises its USB IDs in charging mode and after eject.
/// A block device with nonzero capacity distinguishes data mode, even
/// before the filesystem is mounted.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub(super) fn has_storage(usb: &Path, blocks: &Path) -> io::Result<bool> {
    let usb = usb.canonicalize()?;
    for entry in std::fs::read_dir(blocks)? {
        let Ok(node) = entry?.path().canonicalize() else {
            continue;
        };
        if owns_block(&usb, &node)
            && std::fs::read_to_string(node.join("size"))
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .is_some_and(|sectors| sectors > 0)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// UDisks takes a block device, not a mount point. Select the largest partition
/// per disk, falling back to the whole disk only for an unpartitioned reader.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn mount_candidates(usb: &Path, blocks: &Path, mountinfo: &str) -> io::Result<Vec<PathBuf>> {
    use std::{collections::BTreeMap, fs};
    let usb = usb.canonicalize()?;
    let mounted: BTreeSet<_> = mountinfo
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().nth(2))
        .collect();
    let mut disks = BTreeMap::new();
    for entry in fs::read_dir(blocks)? {
        let Ok(node) = entry?.path().canonicalize() else {
            continue;
        };
        if !owns_block(&usb, &node) {
            continue;
        }
        let Some(parent) = node.parent() else {
            continue;
        };
        let partition = node.join("partition").is_file();
        let disk = if partition { parent } else { &node };
        if !disk.parent().is_some_and(|p| p.ends_with("block")) {
            continue;
        }
        let size = fs::read_to_string(node.join("size"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_default();
        let disk = disk.to_owned();
        let rank = (partition, size, node);
        if disks.get(&disk).is_none_or(|best| rank > *best) {
            disks.insert(disk, rank);
        }
    }
    Ok(disks
        .into_values()
        .filter_map(|(_, size, node)| {
            let id = fs::read_to_string(node.join("dev")).ok()?;
            if size == 0
                || mounted.contains(id.trim())
                || fs::read_to_string(node.join("ro")).ok()?.trim() != "0"
                || blocks.join(id.trim()).canonicalize().ok()? != node
            {
                return None;
            }
            Some(node)
        })
        .take(3)
        .collect())
}

#[cfg(target_os = "linux")]
pub(super) fn mounted(usb: &Path, allow_mount: bool) -> Vec<PathBuf> {
    let blocks = Path::new("/sys/dev/block");
    let info = "/proc/self/mountinfo";
    let Ok(mut text) = std::fs::read_to_string(info) else {
        return vec![];
    };
    if allow_mount
        && let Ok(devices) = mount_candidates(usb, blocks, &text)
        && !devices.is_empty()
    {
        for node in devices {
            let Some(name) = node.file_name() else {
                continue;
            };
            // Recheck ownership after any earlier mount calls. Device names
            // can be recycled if a reader is unplugged during the scan.
            if !Path::new("/sys/class/block")
                .join(name)
                .canonicalize()
                .is_ok_and(|p| p == node)
            {
                continue;
            }
            // UDisks may be absent or the desktop may have mounted it first.
            // Only trust a fresh kernel mount table, never localized command output.
            let _ = Command::new("udisksctl")
                .args([
                    "mount",
                    "--no-user-interaction",
                    "--options",
                    "rw,noexec,nosuid,nodev",
                    "--block-device",
                ])
                .arg(Path::new("/dev").join(name))
                .output();
        }
        text = std::fs::read_to_string(info).unwrap_or_default();
    }
    volumes(usb, blocks, &text).unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn eject_only_the_selected_reader_and_stop_on_error() {
        let temp = tempfile::tempdir().unwrap();
        let [main, a, b, other] = ["main", "card-a", "card-b", "other"].map(|name| {
            let path = temp.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        });
        let reader = |mounts| crate::UsbReader {
            label: String::new(),
            candidates: vec![],
            mounts,
            slots: vec![],
        };
        let mut readers = vec![
            reader(vec![other]),
            reader(vec![main.clone(), a.clone(), b.clone()]),
        ];
        let mut seen = Vec::new();
        eject_volumes(&a, &readers, |p| {
            seen.push(p.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [&main, &b, &a].map(PathBuf::from));
        assert!(eject_volumes(temp.path(), &readers, |_| panic!()).is_err());
        assert!(
            eject_volumes(&main, &readers, |p| {
                assert_eq!(p, a);
                Err(io::Error::other("busy"))
            })
            .is_err()
        );
        eject_volumes(&main, &readers, |p| {
            assert_ne!(p, b);
            if p == a {
                fs::remove_dir(&b)?;
            }
            Ok(())
        })
        .unwrap();
        readers.push(reader(vec![main.clone()]));
        assert!(eject_volumes(&main, &readers, |_| panic!()).is_err());
    }

    #[test]
    fn sony_data_mode_requires_nonempty_storage_on_the_same_usb_device() {
        let temp = tempfile::tempdir().unwrap();
        let usb = temp.path().join("1-2");
        let blocks = temp.path().join("dev-block");
        let disk = usb.join("block/sdb");
        fs::create_dir_all(&disk).unwrap();
        fs::create_dir(&blocks).unwrap();
        assert!(!has_storage(&usb, &blocks).unwrap());
        std::os::unix::fs::symlink(&disk, blocks.join("8:16")).unwrap();
        fs::write(disk.join("size"), "0\n").unwrap();
        assert!(!has_storage(&usb, &blocks).unwrap());
        fs::write(disk.join("size"), "8192\n").unwrap();
        assert!(has_storage(&usb, &blocks).unwrap());
        // A sibling block node missing its `size` file must not abort the scan.
        let missing_size = usb.join("block/sda");
        fs::create_dir_all(&missing_size).unwrap();
        std::os::unix::fs::symlink(&missing_size, blocks.join("8:0")).unwrap();
        assert!(has_storage(&usb, &blocks).unwrap());
        fs::write(disk.join("size"), "0\n").unwrap();
        assert!(!has_storage(&usb, &blocks).unwrap());
        let other = temp.path().join("1-20");
        fs::create_dir(&other).unwrap();
        assert!(!has_storage(&other, &blocks).unwrap());
    }

    #[test]
    fn mount_only_reader_media_and_never_remount_readonly_volumes() {
        let tmp = tempfile::tempdir().unwrap();
        let usb = tmp.path().canonicalize().unwrap().join("1-1");
        let blocks = tmp.path().join("dev/block");
        fs::create_dir_all(&blocks).unwrap();
        let block = |relative: &str, id: &str, size: u64, ro: bool| {
            let node = tmp.path().join(relative);
            fs::create_dir_all(&node).unwrap();
            fs::write(node.join("dev"), id).unwrap();
            fs::write(node.join("size"), size.to_string()).unwrap();
            fs::write(node.join("ro"), if ro { "1" } else { "0" }).unwrap();
            if !node.parent().unwrap().ends_with("block") {
                fs::write(node.join("partition"), "1").unwrap();
            }
            std::os::unix::fs::symlink(&node, blocks.join(id)).unwrap();
        };
        block("1-1/block/sda", "8:0", 120, false);
        block("1-1/block/sda/sda1", "8:1", 10, false);
        block("1-1/block/sda/sda2", "8:2", 100, false);
        block("1-1/block/sdb", "8:16", 50, false);
        block("1-1/block/sdc", "8:32", 0, false);
        block("1-1/block/sr0", "11:0", 100, true);
        block("1-10/block/sdd", "8:48", 100, false);
        block("1-1/1-1.1/block/sde", "8:64", 100, false);
        fs::write(usb.join("1-1.1/idVendor"), "1234").unwrap();
        assert_eq!(
            mount_candidates(&usb, &blocks, "").unwrap(),
            [usb.join("block/sda/sda2"), usb.join("block/sdb")]
        );
        let existing =
            "1 0 8:2 / /books ro - vfat /dev/sda2 ro\n2 0 8:16 / /card rw - vfat /dev/sdb rw";
        assert!(
            mount_candidates(&usb, &blocks, existing)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn associate_only_exact_usb_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        let usb = tmp.path().join("usb/port1");
        let other = tmp.path().join("usb/port10");
        let blocks = tmp.path().join("dev/block");
        let mount = tmp.path().join("Book Reader");
        for dir in [&usb, &other, &blocks, &mount] {
            fs::create_dir_all(dir).unwrap()
        }
        for (n, dev) in [("8:2", &usb), ("8:3", &other)] {
            let partition = dev.join("1:0/block/sdx/sdx1");
            fs::create_dir_all(&partition).unwrap();
            std::os::unix::fs::symlink(partition, blocks.join(n)).unwrap();
        }
        let escaped = mount.to_str().unwrap().replace(' ', "\\040");
        let records = format!(
            "11 2 8:2 / {escaped} rw - vfat /dev/sdz1 rw\n12 2 8:3 / / rw - ext4 /dev/sdz2 rw\n13 2 8:2 /subfolder / rw - vfat /dev/sdz1 rw"
        );
        assert_eq!(volumes(&usb, &blocks, &records).unwrap(), [mount]);
    }

    #[test]
    fn excludes_readonly_and_sorts_by_block_major_minor() {
        let tmp = tempfile::tempdir().unwrap();
        let usb = tmp.path().join("usb/port1");
        let blocks = tmp.path().join("dev/block");
        let m_main = tmp.path().join("Z_Main");
        let m_card = tmp.path().join("A_CardA");
        let m_ro = tmp.path().join("0_Launcher");
        for dir in [&usb, &blocks, &m_main, &m_card, &m_ro] {
            fs::create_dir_all(dir).unwrap();
        }
        for (n, part) in [("8:16", "sdb1"), ("8:17", "sdb2"), ("11:0", "sr0")] {
            let partition = usb.join("1:0/block").join(part);
            fs::create_dir_all(&partition).unwrap();
            std::os::unix::fs::symlink(partition, blocks.join(n)).unwrap();
        }
        let records = format!(
            "20 2 8:17 / {} rw,relatime - vfat /dev/sdb2 rw\n\
             21 2 11:0 / {} ro,relatime - iso9660 /dev/sr0 ro\n\
             22 2 8:16 / {} rw,nosuid - vfat /dev/sdb1 rw",
            m_card.display(),
            m_ro.display(),
            m_main.display(),
        );
        assert_eq!(volumes(&usb, &blocks, &records).unwrap(), [m_main, m_card]);
    }
}

#[cfg(test)]
mod windows_tests {
    use super::*;

    #[test]
    fn windows_drive_extraction_and_ioctl_eject_script() {
        assert_eq!(windows_drive_letter(Path::new(r"E:\")).unwrap(), "E:");
        assert_eq!(
            windows_drive_letter(Path::new(r"\\?\f:\Books")).unwrap(),
            "F:"
        );
        assert!(windows_drive_letter(Path::new("/mnt/kobo")).is_err());

        let script = windows_ioctl_eject_script("E:");
        assert!(script.contains("0x00090018u")); // FSCTL_LOCK_VOLUME
        assert!(script.contains("0x00090020u")); // FSCTL_DISMOUNT_VOLUME
        assert!(script.contains("0x002D4808u")); // IOCTL_STORAGE_EJECT_MEDIA
        assert!(script.contains("Eject('E:')"));
    }
}
