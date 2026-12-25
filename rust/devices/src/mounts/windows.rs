//! Associate drive letters with the exact USB device instance that owns the underlying disk.
//! The volume/disk storage-number join and ordering follow calibre's devices/winusb.py.
#![cfg(any(windows, test))]
use std::ffi::OsStr;
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Disk {
    kind: u32,
    number: u32,
}
#[derive(Clone, Copy)]
struct Volume {
    disk: Disk,
    partition: u32,
    letter: u8,
}

/// Share a snapshot of Windows drive letters between the readers in one discovery pass.
#[derive(Default)]
pub struct Mounts {
    drives: Vec<Volume>,
}
impl Mounts {
    #[cfg(windows)]
    pub fn scan() -> Self {
        Self {
            drives: native::drive_letters(),
        }
    }

    #[cfg(windows)]
    pub fn for_device(&self, instance_id: &OsStr) -> Vec<PathBuf> {
        if self.drives.is_empty() {
            return Vec::new();
        }
        self.select(&native::disks(instance_id))
            .into_iter()
            .filter(|path| native::is_writable_volume(path))
            .collect()
    }

    fn select(&self, disks: &BTreeSet<Disk>) -> Vec<PathBuf> {
        let mut found = BTreeSet::new();
        for v in &self.drives {
            if disks.contains(&v.disk) {
                found.insert((v.disk.number, v.partition, v.letter));
            }
        }
        found
            .into_iter()
            .map(|(_, _, letter)| PathBuf::from(format!("{}:\\", char::from(letter))))
            .collect()
    }
}

/// Walk through storage bridges and composite interfaces. A downstream physical USB device
/// is a distinct reader, even when its VID and PID or displayed name match the parent.
fn owned_nodes<T: Copy + Ord>(
    root: T,
    mut children: impl FnMut(T) -> Vec<T>,
    mut instance_id: impl FnMut(T) -> Option<String>,
) -> Vec<T> {
    let mut pending = vec![root];
    let mut seen = BTreeSet::new();
    let mut owned = Vec::new();
    while let Some(node) = pending.pop() {
        if !seen.insert(node) {
            continue;
        }
        let Some(id) = instance_id(node) else {
            continue;
        };
        let key = id.to_ascii_uppercase();
        let mut components = key.split('\\');
        let bus = components.next();
        let hardware = components.next().unwrap_or_default();
        if node != root && bus == Some("USB") && !hardware.split('&').any(|s| s.starts_with("MI_"))
        {
            continue;
        }
        owned.push(node);
        pending.extend(children(node));
    }
    owned
}

// Sony reader firmware also exposes installer/configuration partitions as disks.
fn is_book_disk(instance: &OsStr, interface: &OsStr) -> bool {
    let upper = instance.to_string_lossy().to_ascii_uppercase();
    let mut parts = upper.split('\\');
    if parts.next() != Some("USB") {
        return true;
    }
    let hardware = parts
        .next()
        .unwrap_or_default()
        .split('&')
        .collect::<Vec<_>>();
    if !hardware.contains(&"VID_054C") {
        return true;
    }
    let path = interface.to_string_lossy().to_ascii_uppercase();
    if hardware.contains(&"PID_05C2") {
        return !path.contains("_LAUNCHER") && !path.contains("_SETTING");
    }
    !(hardware.contains(&"PID_031E") && path.contains("_LAUNCHER"))
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::{
        ffi::{OsString, c_void},
        fs::OpenOptions,
        mem::size_of,
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            io::AsRawHandle,
        },
        path::Path,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Devices::DeviceAndDriverInstallation::*,
        Storage::FileSystem::*,
        System::{
            Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE},
            IO::DeviceIoControl,
            Ioctl::{
                GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER,
            },
            SystemServices::FILE_READ_ONLY_VOLUME,
            WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
        },
    };

    fn wide(value: &OsStr) -> Option<Vec<u16>> {
        let mut value = value.encode_wide().collect::<Vec<_>>();
        if value.is_empty() || value.contains(&0) {
            return None;
        }
        value.push(0);
        Some(value)
    }

    // Query only; a device handle with zero desired access is sufficient for this IOCTL.
    fn storage(path: &OsStr) -> Option<(Disk, u32)> {
        let f = OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(Path::new(path))
            .ok()?;
        let mut out = STORAGE_DEVICE_NUMBER::default();
        let mut bytes = 0;
        // SAFETY: Both output buffers live until DeviceIoControl returns. The file owns its handle.
        let ok = unsafe {
            DeviceIoControl(
                f.as_raw_handle(),
                IOCTL_STORAGE_GET_DEVICE_NUMBER,
                null(),
                0,
                (&mut out as *mut STORAGE_DEVICE_NUMBER).cast::<c_void>(),
                size_of::<STORAGE_DEVICE_NUMBER>() as u32,
                &mut bytes,
                null_mut(),
            )
        };
        (ok != 0 && bytes as usize == size_of::<STORAGE_DEVICE_NUMBER>()).then_some((
            Disk {
                kind: out.DeviceType,
                number: out.DeviceNumber,
            },
            out.PartitionNumber,
        ))
    }

    pub(super) fn drive_letters() -> Vec<Volume> {
        // SAFETY: No pointer arguments; the mask maps bit zero to A:.
        let letters = unsafe { GetLogicalDrives() };
        (0..26)
            .filter(|i| letters & (1u32 << i) != 0)
            .filter_map(|i| {
                let letter = b'A' + i;
                let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
                // SAFETY: root is a NUL-terminated UTF-16 drive root path.
                let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
                if !matches!(kind, DRIVE_REMOVABLE | DRIVE_FIXED) {
                    return None;
                }
                let devpath = format!(r"\\.\{}:", char::from(letter));
                let (disk, partition) = storage(OsStr::new(&devpath))?;
                Some(Volume {
                    disk,
                    partition,
                    letter,
                })
            })
            .collect()
    }

    struct ThreadErrorModeGuard(Option<THREAD_ERROR_MODE>);

    impl ThreadErrorModeGuard {
        fn suppress_critical_errors() -> Self {
            let mut prev = 0;
            // SAFETY: &mut prev is valid for writing a THREAD_ERROR_MODE.
            let ok = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut prev) };
            Self((ok != 0).then_some(prev))
        }
    }

    impl Drop for ThreadErrorModeGuard {
        fn drop(&mut self) {
            if let Some(prev) = self.0 {
                // SAFETY: prev was returned by SetThreadErrorMode; lpoldmode may be null.
                let _ = unsafe { SetThreadErrorMode(prev, null_mut()) };
            }
        }
    }

    /// Check volume writability and readiness only for drives already matched
    /// to a USB reader's disks, suppressing critical-error dialogs on unready/empty card LUNs.
    pub(super) fn is_writable_volume(path: &Path) -> bool {
        let Some(root) = wide(path.as_os_str()) else {
            return false;
        };
        let _error_mode = ThreadErrorModeGuard::suppress_critical_errors();
        let mut flags = 0;
        // SAFETY: root is NUL-terminated UTF-16, optional buffers are null with length 0, and &mut flags is writable.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        };
        if ok == 0 || flags & FILE_READ_ONLY_VOLUME != 0 {
            return false;
        }
        let mut space = 0;
        // SAFETY: root is NUL-terminated UTF-16 and &mut space is valid for writing u64.
        unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut space, null_mut(), null_mut()) != 0 }
    }

    fn locate(id: &OsStr) -> Option<u32> {
        let id = wide(id)?;
        let mut node = 0;
        // SAFETY: id is NUL-terminated UTF-16 and &mut node is valid for writing a DEVINST.
        (unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) }
            == CR_SUCCESS)
            .then_some(node)
    }
    fn id(node: u32) -> Option<OsString> {
        let mut name = [0u16; MAX_DEVICE_ID_LEN as usize];
        // SAFETY: name has MAX_DEVICE_ID_LEN UTF-16 elements, matching the length passed.
        if unsafe { CM_Get_Device_IDW(node, name.as_mut_ptr(), name.len() as u32, 0) } != CR_SUCCESS
        {
            return None;
        }
        let end = name.iter().position(|&c| c == 0)?;
        Some(OsString::from_wide(&name[..end]))
    }
    fn children(node: u32) -> Vec<u32> {
        let mut child = 0;
        let mut found = BTreeSet::new();
        // SAFETY: Configuration Manager writes one local, opaque devnode handle at a time.
        if unsafe { CM_Get_Child(&mut child, node, 0) } == CR_SUCCESS {
            while found.insert(child) {
                let mut next = 0;
                // SAFETY: &mut next is writable and child is an opaque DEVINST returned by CM.
                if unsafe { CM_Get_Sibling(&mut next, child, 0) } != CR_SUCCESS {
                    break;
                }
                child = next;
            }
        }
        found.into_iter().collect()
    }
    fn interfaces(id: &OsStr) -> Vec<OsString> {
        let Some(id) = wide(id) else {
            return vec![];
        };
        // Retry when a plug/unplug event changes the multi-string between the two calls.
        for _ in 0..3 {
            let mut len = 0;
            let guid = &GUID_DEVINTERFACE_DISK;
            let present = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
            // SAFETY: guid, NUL-terminated id, and &mut len are valid for the duration of the call.
            if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, guid, id.as_ptr(), present) }
                != CR_SUCCESS
                || !(2..=1_048_576).contains(&len)
            {
                return vec![];
            }
            let mut names = vec![0u16; len as usize];
            // SAFETY: names has `len` UTF-16 elements matching the buffer length passed.
            match unsafe {
                CM_Get_Device_Interface_ListW(guid, id.as_ptr(), names.as_mut_ptr(), len, present)
            } {
                CR_SUCCESS => {
                    return names
                        .split(|&c| c == 0)
                        .take_while(|p| !p.is_empty())
                        .map(OsString::from_wide)
                        .collect();
                }
                CR_BUFFER_SMALL => continue,
                _ => return vec![],
            }
        }
        vec![]
    }
    pub(super) fn disks(instance: &OsStr) -> BTreeSet<Disk> {
        let Some(root) = locate(instance) else {
            return BTreeSet::new();
        };
        // A composite interface can be presented separately by a USB enumeration provider.
        // Resolve only its real parent, rather than looking up another device with its VID/PID.
        let composite = instance
            .to_string_lossy()
            .split('\\')
            .nth(1)
            .is_some_and(|hw| {
                hw.to_ascii_uppercase()
                    .split('&')
                    .any(|s| s.starts_with("MI_"))
            });
        let mut parent = 0;
        // SAFETY: &mut parent is writable and root is an opaque DEVINST returned by CM_Locate_DevNodeW.
        let root = if composite && unsafe { CM_Get_Parent(&mut parent, root, 0) } == CR_SUCCESS {
            parent
        } else {
            root
        };
        let mut ids = std::collections::BTreeMap::new();
        owned_nodes(root, children, |node| {
            let value = id(node)?;
            let text = value.to_string_lossy().into_owned();
            ids.insert(node, value);
            Some(text)
        })
        .into_iter()
        .filter_map(|node| ids.remove(&node))
        .flat_map(|n| interfaces(&n))
        .filter(|p| is_book_disk(instance, p))
        .filter_map(|p| storage(&p).map(|(disk, _)| disk))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sorts_cards_by_disk_and_partition_and_does_not_guess_from_letter() {
        let disk = Disk {
            kind: 7,
            number: 10,
        };
        let other = Disk {
            kind: 7,
            number: 21,
        };
        let second = Disk {
            kind: 7,
            number: 11,
        };
        let wrong_kind = Disk {
            kind: 2,
            number: 10,
        };
        let drives = [
            (other, 1, b'F'),
            (disk, 2, b'D'),
            (disk, 1, b'Z'),
            (wrong_kind, 1, b'X'),
            (second, 1, b'E'),
            (disk, 2, b'D'),
        ];
        let snapshot = Mounts {
            drives: drives
                .into_iter()
                .map(|(disk, partition, letter)| Volume {
                    disk,
                    partition,
                    letter,
                })
                .collect(),
        };
        assert_eq!(
            snapshot.select(&[disk, second].into_iter().collect()),
            [
                PathBuf::from("Z:\\"),
                PathBuf::from("D:\\"),
                PathBuf::from("E:\\")
            ]
        );
        assert!(snapshot.select(&BTreeSet::new()).is_empty());
    }
    #[test]
    fn composite_descendants_and_identical_sibling_reader() {
        let ids = [
            r"USB\VID_2237&PID_4232\ONE",
            r"USB\VID_2237&PID_4232&MI_01\A",
            r"USBSTOR\DISK&VEN_KOBO\LUN0",
            r"USB\VID_2237&PID_4232\TWO",
            r"SCSI\DISK\LUN0",
        ];
        let owned = owned_nodes(
            0,
            |n| match n {
                0 => vec![1, 3],
                1 => vec![2],
                3 => vec![4],
                _ => vec![],
            },
            |n| ids.get(n).map(|v| v.to_string()),
        );
        assert_eq!(owned, [0, 1, 2]);
    }
    #[test]
    fn replays_stock_windows_partitions_and_usb_ancestry() {
        for line in include_str!("win32/tests/reference.tsv").lines() {
            let parts = line.split('\t').collect::<Vec<_>>();
            let root: usize = parts[1].parse().unwrap();
            let nodes = parts[2]
                .split(';')
                .map(|n| n.split(',').collect::<Vec<_>>())
                .collect::<Vec<_>>();
            let owned = owned_nodes(
                root,
                |node| {
                    nodes
                        .iter()
                        .enumerate()
                        .filter_map(|(i, n)| {
                            (n[0].parse::<isize>().unwrap() == node as isize).then_some(i)
                        })
                        .collect()
                },
                |node| Some(nodes[node][1].to_owned()),
            );
            let disks = owned
                .into_iter()
                .filter_map(|i| {
                    let kind = nodes[i][2].parse().unwrap();
                    let number = nodes[i][3].parse().unwrap();
                    (kind != 0).then_some(Disk { kind, number })
                })
                .collect();
            let drives = parts[3]
                .split(';')
                .filter(|v| !v.is_empty())
                .filter_map(|v| {
                    let f = v.split(',').collect::<Vec<_>>();
                    (matches!(f[4], "2" | "3") && f[5] == "0").then(|| Volume {
                        disk: Disk {
                            kind: f[1].parse().unwrap(),
                            number: f[2].parse().unwrap(),
                        },
                        partition: f[3].parse().unwrap(),
                        letter: f[0].as_bytes()[0],
                    })
                })
                .collect();
            let actual = Mounts { drives }
                .select(&disks)
                .iter()
                .map(|path| path.to_str().unwrap().chars().next().unwrap())
                .collect::<String>();
            assert_eq!(
                Some(actual.as_str()),
                parts[4].strip_prefix("letters="),
                "{}",
                parts[0]
            );
        }
    }

    #[test]
    fn sony_filters_only_its_firmware_disks() {
        for (id, launcher, settings) in [
            (r"USB\VID_054C&PID_05C2\X", false, false),
            (r"USB\VID_054C&PID_031E\X", false, true),
            (r"USB\VID_1234&PID_05C2\X", true, true),
        ] {
            let id = OsStr::new(id);
            assert_eq!(is_book_disk(id, OsStr::new("VEN_SONY_LAUNCHER")), launcher);
            assert_eq!(is_book_disk(id, OsStr::new("VEN_SONY_SETTING")), settings);
            assert!(is_book_disk(id, OsStr::new("VEN_SONY_READER")));
        }
    }
    #[cfg(windows)]
    #[test]
    fn scan_does_not_assign_virtual_or_network_drives_to_an_absent_reader() {
        assert!(
            Mounts::scan()
                .for_device(OsStr::new(r"USB\VID_FFFF&PID_FFFF\not-a-reader"))
                .is_empty()
        );
    }
}
