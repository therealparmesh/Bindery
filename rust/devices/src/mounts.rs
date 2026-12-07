//! Match mountinfo's kernel device number to the exact USB parent in sysfs,
//! and safely eject/unmount USB mass-storage reader volumes.
#[cfg(any(target_os = "linux", all(test, unix)))]
use std::collections::BTreeSet;
#[cfg(any(target_os = "linux", all(test, unix)))]
use std::path::PathBuf;
use std::{io, path::Path, process::Command};

/// Safely eject or unmount a USB mass-storage device volume.
pub fn eject_mounted(root: &Path) -> io::Result<()> {
    if root.as_os_str().is_empty() || !root.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Mounted device path does not exist",
        ));
    }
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
            .args(["-n", "-o", "SOURCE", "--target"])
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
        let raw = root.to_string_lossy();
        let trimmed = raw.trim_start_matches(r"\\?\");
        let drive = trimmed
            .chars()
            .next()
            .filter(|c| c.is_ascii_alphabetic())
            .filter(|_| trimmed.as_bytes().get(1) == Some(&b':'))
            .map(|c| format!("{c}:"))
            .ok_or_else(|| io::Error::other("Invalid Windows drive path for eject"))?;
        let script = format!(
            "$shell = New-Object -comObject Shell.Application; \
             $item = $shell.Namespace(17).ParseName('{drive}'); \
             if ($null -eq $item) {{ exit 1 }}; \
             $item.InvokeVerb('Eject')"
        );
        let ps = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output();
        if let Ok(out) = &ps
            && out.status.success()
        {
            return Ok(());
        }
        let dismount = Command::new("mountvol")
            .args([format!(r"{drive}\"), "/P".into()])
            .output();
        if let Ok(out) = &dismount
            && out.status.success()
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

#[cfg(any(target_os = "linux", all(test, unix)))]
fn unescape(input: &str) -> Option<PathBuf> {
    #[cfg(unix)]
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
    #[cfg(unix)]
    return Some(std::ffi::OsString::from_vec(data).into());
    #[cfg(not(unix))]
    Some(String::from_utf8(data).ok()?.into())
}

#[cfg(any(target_os = "linux", all(test, unix)))]
pub(super) fn volumes(sysfs: &Path, blocks: &Path, mountinfo: &str) -> io::Result<Vec<PathBuf>> {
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
                .is_ok_and(|p| p.starts_with(&usb))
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

#[cfg(target_os = "linux")]
pub(super) fn mounted(usb: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .ok()
        .and_then(|text| volumes(usb, Path::new("/sys/dev/block"), &text).ok())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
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
