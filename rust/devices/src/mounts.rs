//! Match mountinfo's kernel device number to the exact USB parent in sysfs.
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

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

pub(super) fn volumes(sysfs: &Path, blocks: &Path, mountinfo: &str) -> io::Result<Vec<PathBuf>> {
    let usb = sysfs.canonicalize()?;
    let mut paths = BTreeSet::new();
    for line in mountinfo.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().take(6).collect();
        if fields.len() < 6 || fields[3] != "/" {
            continue;
        }
        let Some((major, minor)) = fields[2].split_once(':') else {
            continue;
        };
        if major.parse::<u32>().is_err() || minor.parse::<u32>().is_err() {
            continue;
        }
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
        paths.insert(path);
    }
    Ok(paths.into_iter().collect())
}

#[cfg(target_os = "linux")]
pub(super) fn mounted(usb: &Path) -> Vec<PathBuf> {
    fs::read_to_string("/proc/self/mountinfo")
        .ok()
        .and_then(|text| volumes(usb, Path::new("/sys/dev/block"), &text).ok())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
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
}
