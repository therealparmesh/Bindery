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
    crate::diag::record(
        "mounts",
        "eject_start",
        format_args!("root={}", crate::diag::quote(&root.display().to_string())),
    );
    let readers = crate::scan_usb(false)?;
    let result = {
        #[cfg(target_os = "linux")]
        {
            eject_linux_reader(root, &readers)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let force_unmount = readers
                .iter()
                .find(|r| r.mounts.iter().any(|p| same_mount(p, root)))
                .is_some_and(|r| r.candidates.iter().any(|d| d.class.ends_with(".HANLINV5")));
            eject_volumes(root, &readers, volume_present_for_eject, |p| {
                eject_volume(p, force_unmount)
            })
        }
    };
    match &result {
        Ok(()) => crate::diag::record(
            "mounts",
            "eject_ok",
            format_args!("root={}", crate::diag::quote(&root.display().to_string())),
        ),
        Err(err) => crate::diag::record(
            "mounts",
            "eject_err",
            format_args!(
                "root={} err={}",
                crate::diag::quote(&root.display().to_string()),
                crate::diag::quote(&err.to_string()),
            ),
        ),
    }
    result
}

#[cfg(target_os = "linux")]
fn linux_mount_source(root: &Path) -> Option<String> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .ok()
        .and_then(|text| mount_source_in_mountinfo(root, &text))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            Command::new("findmnt")
                .args(["-n", "-o", "SOURCE", "--mountpoint"])
                .arg(root)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .next()
                        .map(|s| s.trim().to_owned())
                })
                .filter(|s| !s.is_empty())
        })
}

/// On Linux, unmount every mounted volume of a multi-LUN/multi-partition reader
/// first, then power off / eject the USB drive so no sibling stays mounted
/// during SCSI eject.
#[cfg(target_os = "linux")]
fn eject_linux_reader(root: &Path, readers: &[crate::UsbReader]) -> io::Result<()> {
    let mut targets: Vec<(PathBuf, Option<String>)> = Vec::new();
    eject_volumes(root, readers, volume_present_for_eject, |p| {
        targets.push((p.to_path_buf(), linux_mount_source(p)));
        Ok(())
    })?;
    if targets.len() == 1 {
        let (path, dev) = &targets[0];
        let gio = Command::new("gio").args(["mount", "-e"]).arg(path).output();
        if let Ok(out) = &gio
            && out.status.success()
        {
            crate::diag::record(
                "mounts",
                "eject_step",
                format_args!(
                    "os=linux tool=gio action=eject path={}",
                    crate::diag::quote(&path.display().to_string()),
                ),
            );
            return Ok(());
        }
        if let Err(err) = unmount_linux_volume(path, dev.as_deref()) {
            let eject = Command::new("eject")
                .arg(dev.as_deref().map_or(path.as_path(), Path::new))
                .output();
            if eject.is_ok_and(|o| o.status.success()) {
                crate::diag::record(
                    "mounts",
                    "eject_step",
                    format_args!(
                        "os=linux tool=eject action=fallback path={}",
                        crate::diag::quote(&path.display().to_string()),
                    ),
                );
                return Ok(());
            }
            return Err(err);
        }
        if let Some(d) = dev.as_deref() {
            power_off_linux_device(d);
        }
        return Ok(());
    }
    let mut devices = Vec::new();
    for (path, dev) in &targets {
        if volume_present_for_eject(path)? {
            unmount_linux_volume(path, dev.as_deref())?;
        }
        if let Some(d) = dev.as_deref()
            && !devices.iter().any(|existing: &String| existing == d)
        {
            devices.push(d.to_owned());
        }
    }
    for d in &devices {
        power_off_linux_device(d);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn unmount_linux_volume(root: &Path, dev: Option<&str>) -> io::Result<()> {
    let udisks_unmount = dev.map(|d| {
        Command::new("udisksctl")
            .args(["unmount", "--no-user-interaction", "-b", d])
            .output()
    });
    if udisks_unmount
        .as_ref()
        .is_some_and(|res| res.as_ref().is_ok_and(|o| o.status.success()))
    {
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=linux tool=udisksctl action=unmount dev={}",
                crate::diag::quote(dev.unwrap_or_default()),
            ),
        );
        return Ok(());
    }
    let gio = Command::new("gio").args(["mount", "-u"]).arg(root).output();
    if let Ok(out) = &gio
        && out.status.success()
    {
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=linux tool=gio action=unmount path={}",
                crate::diag::quote(&root.display().to_string()),
            ),
        );
        return Ok(());
    }
    let umount = Command::new("umount").arg(root).output();
    if let Ok(out) = &umount
        && out.status.success()
    {
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=linux tool=umount action=unmount path={}",
                crate::diag::quote(&root.display().to_string()),
            ),
        );
        return Ok(());
    }
    let msg = umount
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            udisks_unmount
                .and_then(Result::ok)
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            gio.ok()
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "Unable to unmount device".into());
    Err(io::Error::other(msg))
}

#[cfg(target_os = "linux")]
fn power_off_linux_device(dev: &str) {
    let powered_off = Command::new("udisksctl")
        .args(["power-off", "--no-user-interaction", "-b", dev])
        .output()
        .is_ok_and(|o| o.status.success());
    if powered_off {
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=linux tool=udisksctl action=power_off dev={}",
                crate::diag::quote(dev)
            ),
        );
    } else {
        let ok = Command::new("eject")
            .arg(dev)
            .output()
            .is_ok_and(|o| o.status.success());
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=linux tool=eject action=power_off dev={} ok={ok}",
                crate::diag::quote(dev),
            ),
        );
    }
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
    mut volume_present: impl FnMut(&Path) -> io::Result<bool>,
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
        if volume_present(path)? {
            eject(path)?;
        }
    }
    Ok(())
}

fn volume_present_for_eject(path: &Path) -> io::Result<bool> {
    match path.try_exists() {
        Ok(false) => Ok(false),
        Ok(true) => {
            #[cfg(target_os = "linux")]
            {
                // Static mountpoint directories stay on disk after a sibling eject unmounts them.
                if let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") {
                    return Ok(mount_source_in_mountinfo(path, &text).is_some());
                }
                if let Ok(out) = Command::new("findmnt")
                    .args(["--mountpoint"])
                    .arg(path)
                    .output()
                {
                    return Ok(out.status.success());
                }
            }
            Ok(true)
        }
        Err(err) => {
            // On Windows multi-LUN readers, ejecting the first LUN can leave the sibling
            // drive letter assigned with ERROR_NOT_READY (21) or ERROR_DEVICE_NOT_CONNECTED (1167).
            if matches!(err.raw_os_error(), Some(21 | 1167)) {
                Ok(false)
            } else {
                Err(err)
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn eject_volume(root: &Path, force_unmount: bool) -> io::Result<()> {
    #[cfg(not(target_os = "macos"))]
    let _ = force_unmount;
    #[cfg(target_os = "macos")]
    {
        let args: &[&str] = if force_unmount {
            &["unmount", "force"]
        } else {
            &["eject"]
        };
        let output = Command::new("diskutil").args(args).arg(root).output()?;
        let action = if force_unmount {
            "unmount force"
        } else {
            "eject"
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            return Err(io::Error::other(format!(
                "diskutil {action} failed: {detail}"
            )));
        }
        crate::diag::record(
            "mounts",
            "eject_step",
            format_args!(
                "os=macos tool=diskutil action={} path={}",
                crate::diag::quote(action),
                crate::diag::quote(&root.display().to_string()),
            ),
        );
        Ok(())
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
            crate::diag::record(
                "mounts",
                "eject_step",
                format_args!("os=windows tool=ioctl drive={drive}"),
            );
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
                    crate::diag::record(
                        "mounts",
                        "eject_step",
                        format_args!("os=windows tool=shell_eject drive={drive}"),
                    );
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
            crate::diag::record(
                "mounts",
                "eject_step",
                format_args!("os=windows tool=mountvol drive={drive}"),
            );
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
    [StructLayout(LayoutKind.Sequential)]\n\
    struct STORAGE_DEVICE_NUMBER {{ public uint DeviceType; public uint DeviceNumber; public uint PartitionNumber; }}\n\
    [StructLayout(LayoutKind.Sequential)]\n\
    struct SP_DEVINFO_DATA {{ public uint cbSize; public Guid ClassGuid; public uint DevInst; public IntPtr Reserved; }}\n\
    [StructLayout(LayoutKind.Sequential)]\n\
    struct SP_DEVICE_INTERFACE_DATA {{ public uint cbSize; public Guid InterfaceClassGuid; public uint Flags; public IntPtr Reserved; }}\n\
    [DllImport(\"kernel32.dll\", EntryPoint = \"CreateFileW\", SetLastError = true, CharSet = CharSet.Unicode)]\n\
    static extern IntPtr CreateFile(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr tmpl);\n\
    [DllImport(\"kernel32.dll\", SetLastError = true)]\n\
    static extern bool DeviceIoControl(IntPtr h, uint code, byte[] inBuf, uint inSize, IntPtr outBuf, uint outSize, out uint ret, IntPtr ov);\n\
    [DllImport(\"kernel32.dll\", SetLastError = true)]\n\
    static extern bool CloseHandle(IntPtr h);\n\
    [DllImport(\"setupapi.dll\", EntryPoint = \"SetupDiGetClassDevsW\", SetLastError = true, CharSet = CharSet.Unicode)]\n\
    static extern IntPtr SetupDiGetClassDevs(ref Guid classGuid, IntPtr enumerator, IntPtr hwndParent, uint flags);\n\
    [DllImport(\"setupapi.dll\", SetLastError = true)]\n\
    static extern bool SetupDiEnumDeviceInterfaces(IntPtr set, IntPtr info, ref Guid guid, uint idx, ref SP_DEVICE_INTERFACE_DATA data);\n\
    [DllImport(\"setupapi.dll\", EntryPoint = \"SetupDiGetDeviceInterfaceDetailW\", SetLastError = true, CharSet = CharSet.Unicode)]\n\
    static extern bool SetupDiGetDeviceInterfaceDetail(IntPtr set, ref SP_DEVICE_INTERFACE_DATA data, IntPtr detail, uint size, out uint req, ref SP_DEVINFO_DATA dev);\n\
    [DllImport(\"setupapi.dll\", SetLastError = true)]\n\
    static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);\n\
    [DllImport(\"cfgmgr32.dll\")]\n\
    static extern uint CM_Get_Parent(out uint parent, uint devInst, uint flags);\n\
    [DllImport(\"cfgmgr32.dll\", EntryPoint = \"CM_Get_Device_IDW\", CharSet = CharSet.Unicode)]\n\
    static extern uint CM_Get_Device_ID(uint devInst, System.Text.StringBuilder buf, int bufLen, uint flags);\n\
    [DllImport(\"cfgmgr32.dll\", EntryPoint = \"CM_Request_Device_EjectW\", CharSet = CharSet.Unicode)]\n\
    static extern uint CM_Request_Device_Eject(uint devInst, out int vetoType, System.Text.StringBuilder vetoName, int nameLen, uint flags);\n\
    static bool TryDeviceNumber(IntPtr h, out uint diskType, out uint diskNum) {{\n\
        diskType = 0;\n\
        diskNum = 0;\n\
        int sz = Marshal.SizeOf(typeof(STORAGE_DEVICE_NUMBER));\n\
        IntPtr buf = Marshal.AllocHGlobal(sz);\n\
        try {{\n\
            uint ret;\n\
            if (!DeviceIoControl(h, 0x002D1080u, null, 0, buf, (uint)sz, out ret, IntPtr.Zero)) return false;\n\
            var sdn = (STORAGE_DEVICE_NUMBER)Marshal.PtrToStructure(buf, typeof(STORAGE_DEVICE_NUMBER));\n\
            diskType = sdn.DeviceType;\n\
            diskNum = sdn.DeviceNumber;\n\
            return true;\n\
        }} finally {{ Marshal.FreeHGlobal(buf); }}\n\
    }}\n\
    static bool TryPnPEject(uint diskType, uint diskNum) {{\n\
        Guid diskGuid = new Guid(\"53F56307-B6BF-11D0-94F2-00A0C91EFB8B\");\n\
        IntPtr set = SetupDiGetClassDevs(ref diskGuid, IntPtr.Zero, IntPtr.Zero, 0x12u);\n\
        if (set == new IntPtr(-1)) return false;\n\
        try {{\n\
            for (uint i = 0; ; i++) {{\n\
                SP_DEVICE_INTERFACE_DATA ifData = new SP_DEVICE_INTERFACE_DATA {{ cbSize = (uint)Marshal.SizeOf(typeof(SP_DEVICE_INTERFACE_DATA)) }};\n\
                if (!SetupDiEnumDeviceInterfaces(set, IntPtr.Zero, ref diskGuid, i, ref ifData)) break;\n\
                SP_DEVINFO_DATA devData = new SP_DEVINFO_DATA {{ cbSize = (uint)Marshal.SizeOf(typeof(SP_DEVINFO_DATA)) }};\n\
                uint req;\n\
                SetupDiGetDeviceInterfaceDetail(set, ref ifData, IntPtr.Zero, 0, out req, ref devData);\n\
                if (req < 8) continue;\n\
                IntPtr detail = Marshal.AllocHGlobal((int)req);\n\
                try {{\n\
                    Marshal.WriteInt32(detail, IntPtr.Size == 8 ? 8 : 6);\n\
                    if (!SetupDiGetDeviceInterfaceDetail(set, ref ifData, detail, req, out req, ref devData)) continue;\n\
                    string path = Marshal.PtrToStringUni(IntPtr.Add(detail, 4));\n\
                    if (string.IsNullOrEmpty(path)) continue;\n\
                    IntPtr dh = CreateFile(path, 0u, 3u, IntPtr.Zero, 3u, 0u, IntPtr.Zero);\n\
                    if (dh == new IntPtr(-1)) continue;\n\
                    uint dt, num;\n\
                    bool matched = TryDeviceNumber(dh, out dt, out num) && dt == diskType && num == diskNum;\n\
                    CloseHandle(dh);\n\
                    if (!matched) continue;\n\
                    uint parent;\n\
                    if (CM_Get_Parent(out parent, devData.DevInst, 0u) != 0u) return false;\n\
                    var idBuf = new System.Text.StringBuilder(260);\n\
                    if (CM_Get_Device_ID(parent, idBuf, idBuf.Capacity, 0u) == 0u) {{\n\
                        string pid = idBuf.ToString();\n\
                        uint grandParent;\n\
                        if (pid.StartsWith(\"USB\\\\\", StringComparison.OrdinalIgnoreCase) &&\n\
                            pid.IndexOf(\"&MI_\", StringComparison.OrdinalIgnoreCase) >= 0 &&\n\
                            CM_Get_Parent(out grandParent, parent, 0u) == 0u) {{\n\
                            parent = grandParent;\n\
                        }}\n\
                    }}\n\
                    int veto;\n\
                    var sb = new System.Text.StringBuilder(260);\n\
                    return CM_Request_Device_Eject(parent, out veto, sb, sb.Capacity, 0u) == 0u && veto == 0;\n\
                }} finally {{ Marshal.FreeHGlobal(detail); }}\n\
            }}\n\
            return false;\n\
        }} finally {{ SetupDiDestroyDeviceInfoList(set); }}\n\
    }}\n\
    public static int Eject(string drive) {{\n\
        string devPath = @\"\\\\.\\\" + drive;\n\
        uint diskType = 0, diskNum = 0;\n\
        bool hasDisk = false;\n\
        bool ejected = false;\n\
        int lastErr = 0;\n\
        IntPtr h = CreateFile(devPath, 0xC0000000u, 3u, IntPtr.Zero, 3u, 0u, IntPtr.Zero);\n\
        if (h != new IntPtr(-1)) {{\n\
            hasDisk = TryDeviceNumber(h, out diskType, out diskNum);\n\
            try {{\n\
                uint ret;\n\
                bool locked = false;\n\
                for (int attempt = 0; attempt < 5; attempt++) {{\n\
                    if (DeviceIoControl(h, 0x00090018u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) {{ locked = true; break; }}\n\
                    lastErr = Marshal.GetLastWin32Error();\n\
                    if (attempt < 4) System.Threading.Thread.Sleep(200);\n\
                }}\n\
                if (locked) {{\n\
                    if (DeviceIoControl(h, 0x00090020u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) {{\n\
                        byte[] allow = new byte[] {{ 0 }};\n\
                        DeviceIoControl(h, 0x002D4804u, allow, 1, IntPtr.Zero, 0, out ret, IntPtr.Zero);\n\
                        if (DeviceIoControl(h, 0x002D4808u, null, 0, IntPtr.Zero, 0, out ret, IntPtr.Zero)) {{ ejected = true; }}\n\
                        else {{ lastErr = Marshal.GetLastWin32Error(); }}\n\
                    }} else {{ lastErr = Marshal.GetLastWin32Error(); }}\n\
                }}\n\
            }} finally {{\n\
                CloseHandle(h);\n\
            }}\n\
        }} else {{\n\
            lastErr = Marshal.GetLastWin32Error();\n\
            IntPtr qh = CreateFile(devPath, 0u, 3u, IntPtr.Zero, 3u, 0u, IntPtr.Zero);\n\
            if (qh != new IntPtr(-1)) {{\n\
                try {{ hasDisk = TryDeviceNumber(qh, out diskType, out diskNum); }}\n\
                finally {{ CloseHandle(qh); }}\n\
            }}\n\
        }}\n\
        if (ejected) return 0;\n\
        if (hasDisk && TryPnPEject(diskType, diskNum)) return 0;\n\
        return lastErr != 0 ? lastErr : 1;\n\
    }}\n\
}}\n\
'@\n\
exit ([BinderyWinEject]::Eject('{drive}'))"
    )
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn mount_source_in_mountinfo(target: &Path, mountinfo: &str) -> Option<String> {
    // Scan in reverse so overmounts (e.g., actual /dev/sdXN over systemd autofs) win.
    for line in mountinfo.lines().rev() {
        let mut fields = line.split_ascii_whitespace();
        let Some(mp) = fields.nth(4) else {
            continue;
        };
        let Some(path) = unescape(mp).filter(|p| p.is_absolute()) else {
            continue;
        };
        if !same_mount(&path, target) {
            continue;
        }
        if let Some((_, after_dash)) = line.split_once(" - ")
            && let Some(src) = after_dash.split_ascii_whitespace().nth(1)
            && !src.is_empty()
        {
            return Some(
                unescape(src)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| src.to_owned()),
            );
        }
        return Some(String::new());
    }
    None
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
        if let Some((_, after_dash)) = line.split_once(" - ")
            && let Some(super_opts) = after_dash.split_ascii_whitespace().nth(2)
            && !super_opts.split(',').any(|opt| opt == "rw")
        {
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
        eject_volumes(
            &a,
            &readers,
            |p| p.try_exists(),
            |p| {
                seen.push(p.to_owned());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, [&main, &b, &a].map(PathBuf::from));
        assert!(eject_volumes(temp.path(), &readers, |p| p.try_exists(), |_| panic!()).is_err());
        assert!(
            eject_volumes(
                &main,
                &readers,
                |p| p.try_exists(),
                |p| {
                    assert_eq!(p, a);
                    Err(io::Error::other("busy"))
                },
            )
            .is_err()
        );
        eject_volumes(
            &main,
            &readers,
            |p| p.try_exists(),
            |p| {
                assert_ne!(p, b);
                if p == a {
                    fs::remove_dir(&b)?;
                }
                Ok(())
            },
        )
        .unwrap();
        readers.push(reader(vec![main.clone()]));
        assert!(eject_volumes(&main, &readers, |p| p.try_exists(), |_| panic!()).is_err());
    }

    #[test]
    fn mountinfo_detects_static_mountpoints_and_source_devices() {
        let tmp = tempfile::tempdir().unwrap();
        let mounted = tmp.path().join("Book Reader");
        let unmounted = tmp.path().join("Static Dir");
        fs::create_dir(&mounted).unwrap();
        fs::create_dir(&unmounted).unwrap();
        let escaped = mounted.to_str().unwrap().replace(' ', "\\040");
        let mountinfo = format!("22 2 8:16 / {escaped} rw,nosuid - vfat /dev/sdb1 rw\n");
        assert_eq!(
            mount_source_in_mountinfo(&mounted, &mountinfo).as_deref(),
            Some("/dev/sdb1")
        );
        assert_eq!(mount_source_in_mountinfo(&unmounted, &mountinfo), None);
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
        let m_super_ro = tmp.path().join("1_DirtyFat");
        for dir in [&usb, &blocks, &m_main, &m_card, &m_ro, &m_super_ro] {
            fs::create_dir_all(dir).unwrap();
        }
        for (n, part) in [
            ("8:16", "sdb1"),
            ("8:17", "sdb2"),
            ("8:18", "sdb3"),
            ("11:0", "sr0"),
        ] {
            let partition = usb.join("1:0/block").join(part);
            fs::create_dir_all(&partition).unwrap();
            std::os::unix::fs::symlink(partition, blocks.join(n)).unwrap();
        }
        let records = format!(
            "20 2 8:17 / {} rw,relatime - vfat /dev/sdb2 rw\n\
             21 2 11:0 / {} ro,relatime - iso9660 /dev/sr0 ro\n\
             23 2 8:18 / {} rw,relatime - vfat /dev/sdb3 ro,errors=remount-ro\n\
             22 2 8:16 / {} rw,nosuid - vfat /dev/sdb1 rw",
            m_card.display(),
            m_ro.display(),
            m_super_ro.display(),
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
        assert!(script.contains("CM_Request_Device_EjectW"));
        assert!(script.contains("CM_Get_Device_IDW"));
        assert!(script.contains("Eject('E:')"));
    }
}
