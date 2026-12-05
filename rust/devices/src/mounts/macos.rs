//! Associate currently mounted, writable reader partitions with their exact IOKit USB device.
#![cfg(target_os = "macos")]
use core_foundation::{
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::CFDictionarySetValue,
    string::CFString,
};
use io_kit_sys::{
    IOIteratorNext, IOObjectConformsTo, IOObjectRelease, IORegistryEntryCreateCFProperty,
    IORegistryEntryGetParentEntry, IORegistryEntryGetRegistryEntryID, IOServiceGetMatchingServices,
    IOServiceMatching, types::io_object_t,
};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    io,
    mem::{MaybeUninit, size_of},
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};

struct Object(io_object_t);
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: All handles in Object come from a successful create/get-parent/iterator operation.
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}
impl Object {
    fn parent(&self) -> Option<Self> {
        let mut parent = 0;
        // SAFETY: IOKit retains the parent on success; Object releases it on drop.
        (unsafe { IORegistryEntryGetParentEntry(self.0, c"IOService".as_ptr(), &mut parent) } == 0
            && parent != 0)
            .then_some(parent)
            .map(Self)
    }
    fn usb_ancestor(&self) -> Option<u64> {
        let mut current = self.parent();
        while let Some(node) = current {
            // SAFETY: node.0 is a live IOKit handle owned by Object; static C strings are NUL-terminated.
            if unsafe {
                IOObjectConformsTo(node.0, c"IOUSBHostDevice".as_ptr()) != 0
                    || IOObjectConformsTo(node.0, c"IOUSBDevice".as_ptr()) != 0
            } {
                let mut id = 0;
                // SAFETY: node.0 is a live IOKit handle and &mut id is valid for writing a u64.
                return (unsafe { IORegistryEntryGetRegistryEntryID(node.0, &mut id) } == 0)
                    .then_some(id);
            }
            current = node.parent();
        }
        None
    }
    fn bsd_name(&self) -> Option<String> {
        let key = CFString::new("BSD Name");
        // SAFETY: CreateCFProperty supplies an owned CF reference or null.
        let value = unsafe {
            IORegistryEntryCreateCFProperty(self.0, key.as_concrete_TypeRef(), ptr::null(), 0)
        };
        if value.is_null() {
            return None;
        }
        // SAFETY: value is non-null and created with the CoreFoundation Create Rule.
        unsafe { CFType::wrap_under_create_rule(value) }
            .downcast_into::<CFString>()
            .map(|s| s.to_string())
    }
}
fn media() -> io::Result<Vec<(u64, String)>> {
    // SAFETY: IOServiceGetMatchingServices consumes the dictionary even on failure.
    let matching = unsafe { IOServiceMatching(c"IOMedia".as_ptr()) };
    if matching.is_null() {
        return Err(io::Error::other("No IOMedia match dictionary"));
    }
    let yes = CFBoolean::true_value();
    for key in ["Leaf", "Writable", "Ejectable"] {
        let key = CFString::new(key);
        // SAFETY: matching is a valid mutable CFDictionary that retains these CF keys and values.
        unsafe {
            CFDictionarySetValue(matching, key.as_CFTypeRef(), yes.as_CFTypeRef());
        }
    }
    let mut iterator = 0;
    // SAFETY: matching is valid and consumed by IOServiceGetMatchingServices; &mut iterator is writable.
    let status = unsafe { IOServiceGetMatchingServices(0, matching, &mut iterator) };
    if status != 0 {
        return Err(io::Error::other(format!(
            "Cannot enumerate removable media (IOKit {status:#x})"
        )));
    }
    if iterator == 0 {
        return Ok(Vec::new());
    }
    let iterator = Object(iterator);
    let mut result = Vec::new();
    loop {
        // SAFETY: iterator.0 is a live io_iterator_t owned by Object.
        let raw = unsafe { IOIteratorNext(iterator.0) };
        if raw == 0 {
            break;
        }
        let volume = Object(raw);
        if let Some(id) = volume.usb_ancestor()
            && let Some(name) = volume.bsd_name()
        {
            result.push((id, name))
        }
    }
    Ok(result)
}
fn os_path(fixed: &[libc::c_char]) -> PathBuf {
    PathBuf::from(OsString::from_vec(
        fixed
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect(),
    ))
}
fn mounted_filesystems() -> io::Result<BTreeMap<PathBuf, PathBuf>> {
    // SAFETY: A null buffer with size 0 queries the number of mounted filesystems.
    let count = unsafe { libc::getfsstat(ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut capacity = count as usize + 10;
    loop {
        let size = capacity
            .checked_mul(size_of::<libc::statfs>())
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| io::Error::other("Mount table is too large"))?;
        let mut storage = Vec::<MaybeUninit<libc::statfs>>::with_capacity(capacity);
        // SAFETY: The kernel initializes the entries it reports, up to the byte size supplied.
        let written =
            unsafe { libc::getfsstat(storage.as_mut_ptr().cast(), size, libc::MNT_NOWAIT) };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }
        if written as usize >= capacity {
            capacity = capacity
                .checked_mul(2)
                .ok_or_else(|| io::Error::other("Mount table is too large"))?;
            continue;
        }
        // SAFETY: getfsstat initialized `written` contiguous statfs structs inside storage.
        let elements = unsafe {
            std::slice::from_raw_parts(storage.as_ptr().cast::<libc::statfs>(), written as usize)
        };
        return Ok(elements
            .iter()
            .map(|v| (os_path(&v.f_mntfromname), os_path(&v.f_mntonname)))
            .collect());
    }
}
fn disk_order(name: &str) -> Option<(bool, u32, u32)> {
    let key = name.strip_prefix("disk")?;
    let (disk, part) = key.split_once('s').unwrap_or((key, "0"));
    let part = part.parse::<u32>().ok()?;
    Some((part != 0, disk.parse::<u32>().ok()?, part))
}
#[derive(Default)]
pub struct Mounts {
    devices: HashMap<u64, Vec<PathBuf>>,
}
impl Mounts {
    fn from_entries(mut media: Vec<(u64, String)>, mounts: &BTreeMap<PathBuf, PathBuf>) -> Self {
        // Ventura can report FAT volumes as fat://diskNsM/volume-name.
        // Keep the direct /dev node authoritative if the kernel reports both.
        let mut aliases = BTreeMap::new();
        for (source, dest) in mounts {
            let raw = source.as_os_str().as_bytes();
            if raw.windows(3).any(|part| part == b"://")
                && let Some(name) = raw
                    .rsplit(|b| *b == b'/')
                    .nth(1)
                    .and_then(|v| std::str::from_utf8(v).ok())
                    .filter(|name| disk_order(name).is_some())
            {
                aliases.entry(Path::new("/dev").join(name)).or_insert(dest);
            }
        }
        media.retain(|(_, name)| disk_order(name).is_some());
        media.sort_by_key(|(_, name)| disk_order(name));
        let mut devices = HashMap::<u64, Vec<PathBuf>>::new();
        for (owner, name) in media {
            let device = Path::new("/dev").join(name);
            if let Some(point) = mounts
                .get(&device)
                .or_else(|| aliases.get(&device).copied())
                .filter(|p| p.is_absolute())
            {
                let entries = devices.entry(owner).or_default();
                if !entries.contains(point) {
                    entries.push(point.clone())
                }
            }
        }
        Self { devices }
    }
    pub fn scan() -> io::Result<Self> {
        Ok(Self::from_entries(media()?, &mounted_filesystems()?))
    }
    pub fn for_device(&self, id: u64) -> Vec<PathBuf> {
        self.devices.get(&id).cloned().unwrap_or_default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separates_identical_readers_and_orders_main_and_cards_like_calibre() {
        let rows = [
            (11, "disk18s2"),
            (12, "disk9"),
            (11, "disk8s1"),
            (11, "disk42"),
            (11, "disk18s1"),
            (11, "disk0bogus"),
        ]
        .into_iter()
        .map(|(id, v)| (id, v.into()))
        .collect();
        let mounts = [
            ("disk42", "/Volumes/Main"),
            ("disk18s2", "/Volumes/Card B"),
            ("disk18s1", "/Volumes/Card A"),
            ("disk9", "/Volumes/Other"),
            ("disk0", "/"),
            ("disk0bogus", "/private"),
        ]
        .into_iter()
        .map(|(n, p)| (Path::new("/dev").join(n), PathBuf::from(p)))
        .collect();
        let result = Mounts::from_entries(rows, &mounts);
        assert_eq!(
            result.for_device(11),
            ["/Volumes/Main", "/Volumes/Card A", "/Volumes/Card B"].map(PathBuf::from)
        );
        assert_eq!(result.for_device(12), [PathBuf::from("/Volumes/Other")]);
        assert!(result.for_device(13).is_empty());
    }
    #[test]
    fn recorded_mount_case() {
        let Some(case) = std::env::var_os("CALIBRE_MAC_MOUNT_FIXTURE") else {
            return;
        };
        let data: serde_json::Value = serde_json::from_str(case.to_str().unwrap()).unwrap();
        let media = serde_json::from_value(data["media"].clone()).unwrap();
        let mounts = serde_json::from_value(data["mounts"].clone()).unwrap();
        let actual =
            Mounts::from_entries(media, &mounts).for_device(data["owner"].as_u64().unwrap());
        println!("MOUNT_RESULT {}", serde_json::to_string(&actual).unwrap());
    }
    #[test]
    fn checks_a_mounted_disk_image() {
        let Some(volume) = std::env::var_os("CALIBRE_TEST_DISK_IMAGE_VOLUME") else {
            return;
        };
        let volume = PathBuf::from(volume);
        let disk = std::env::var("CALIBRE_TEST_DISK_IMAGE_BSD_NAME").unwrap();
        let mounts = mounted_filesystems().unwrap();
        assert_eq!(
            Mounts::from_entries(vec![(11, disk)], &mounts).for_device(11),
            std::slice::from_ref(&volume)
        );
        // A disk image appears in the real mount table but has no USB reader ancestor.
        let actual = Mounts::scan().unwrap();
        assert!(
            !actual
                .devices
                .values()
                .flatten()
                .any(|path| path == &volume)
        );
    }
    #[test]
    fn queries_the_running_kernel() {
        assert!(
            mounted_filesystems()
                .unwrap()
                .values()
                .any(|p| p == Path::new("/"))
        );
        Mounts::scan().unwrap();
    }
}
