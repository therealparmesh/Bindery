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
fn mounted_filesystems() -> io::Result<BTreeMap<PathBuf, (PathBuf, bool)>> {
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
            .map(|v| {
                let writable = (v.f_flags & (libc::MNT_RDONLY as u32)) == 0;
                (
                    os_path(&v.f_mntfromname),
                    (os_path(&v.f_mntonname), writable),
                )
            })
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
    devices: HashMap<u64, Vec<(u32, PathBuf)>>,
}
impl Mounts {
    fn from_entries(
        media: Vec<(u64, String)>,
        mounts: &BTreeMap<PathBuf, (PathBuf, bool)>,
    ) -> Self {
        // Ventura can report FAT volumes as fat://diskNsM/volume-name.
        // Keep the direct /dev node authoritative if the kernel reports both.
        let mut aliases = BTreeMap::new();
        for (source, (dest, writable)) in mounts {
            if !writable {
                continue;
            }
            let raw = source.as_os_str().as_bytes();
            if let Some(pos) = raw.windows(3).position(|part| part == b"://")
                && let Some(rest) = raw.get(pos + 3..)
                && let Some(segment) = rest.split(|b| *b == b'/').next()
                && let Some(name) = std::str::from_utf8(segment)
                    .ok()
                    .filter(|name| disk_order(name).is_some())
            {
                aliases.entry(Path::new("/dev").join(name)).or_insert(dest);
            }
        }
        let mut ordered: Vec<_> = media
            .into_iter()
            .filter_map(|(owner, name)| Some((owner, disk_order(&name)?, name)))
            .collect();
        ordered.sort_by_key(|(_, order, _)| *order);
        let mut devices = HashMap::<u64, Vec<(u32, PathBuf)>>::new();
        for (owner, (_, disk, _), name) in ordered {
            let device = Path::new("/dev").join(name);
            if let Some(point) = mounts
                .get(&device)
                .filter(|(_, writable)| *writable)
                .map(|(dest, _)| dest)
                .or_else(|| aliases.get(&device).copied())
                .filter(|p| p.is_absolute())
            {
                let entries = devices.entry(owner).or_default();
                if !entries.iter().any(|(_, path)| path == point) {
                    entries.push((disk, point.clone()))
                }
            }
        }
        Self { devices }
    }
    pub fn scan() -> io::Result<Self> {
        Ok(Self::from_entries(media()?, &mounted_filesystems()?))
    }
    pub fn for_device(&self, id: u64) -> Vec<PathBuf> {
        self.devices
            .get(&id)
            .into_iter()
            .flatten()
            .map(|(_, path)| path.clone())
            .collect()
    }
    pub fn second_disk_is_higher(&self, id: u64) -> Option<bool> {
        let [(first, _), (second, _), ..] = self.devices.get(&id)?.as_slice() else {
            return None;
        };
        Some(second > first)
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
            (11, "disk19s1"),
            (11, "disk0bogus"),
        ]
        .into_iter()
        .map(|(id, v)| (id, v.into()))
        .collect();
        let mounts = [
            ("disk42", "/Volumes/Main", true),
            ("disk18s2", "/Volumes/Card B", true),
            ("disk18s1", "/Volumes/Card A", true),
            ("disk19s1", "/Volumes/ReadOnly", false),
            ("disk9", "/Volumes/Other", true),
            ("disk0", "/", false),
            ("disk0bogus", "/private", true),
        ]
        .into_iter()
        .map(|(n, p, rw)| (Path::new("/dev").join(n), (PathBuf::from(p), rw)))
        .collect();
        let result = Mounts::from_entries(rows, &mounts);
        assert_eq!(
            result.for_device(11),
            ["/Volumes/Main", "/Volumes/Card A", "/Volumes/Card B"].map(PathBuf::from)
        );
        assert_eq!(result.for_device(12), [PathBuf::from("/Volumes/Other")]);
        assert!(result.for_device(13).is_empty());
        assert_eq!(result.second_disk_is_higher(11), Some(false));
        assert_eq!(result.second_disk_is_higher(12), None);
    }
    #[test]
    fn resolves_ventura_url_aliases_without_matching_network_paths() {
        let rows = [
            (1, "disk4s1"),
            (2, "disk5s1"),
            (3, "disk6s1"),
            (4, "disk7s1"),
        ]
        .into_iter()
        .map(|(id, v)| (id, v.into()))
        .collect();
        let mounts = [
            ("fat://disk4s1/KOBOeReader", "/Volumes/KOBOeReader"),
            ("fat://disk5s1", "/Volumes/BareFat"),
            ("fat://disk6s1/Nested/Name", "/Volumes/Nested"),
            ("smb://fileserver/disk7s1/share", "/Volumes/NetworkShare"),
        ]
        .into_iter()
        .map(|(n, p)| (PathBuf::from(n), (PathBuf::from(p), true)))
        .collect();
        let result = Mounts::from_entries(rows, &mounts);
        assert_eq!(
            result.for_device(1),
            [PathBuf::from("/Volumes/KOBOeReader")]
        );
        assert_eq!(result.for_device(2), [PathBuf::from("/Volumes/BareFat")]);
        assert_eq!(result.for_device(3), [PathBuf::from("/Volumes/Nested")]);
        assert!(result.for_device(4).is_empty());
    }
    #[test]
    fn queries_the_running_kernel() {
        assert!(
            mounted_filesystems()
                .unwrap()
                .values()
                .any(|(p, _)| p == Path::new("/"))
        );
        Mounts::scan().unwrap();
    }
}
