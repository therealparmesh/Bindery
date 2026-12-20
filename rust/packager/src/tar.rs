//! Minimal POSIX ustar `.tar.gz` archive writer (pure Rust, zero extra crates).

use flate2::Compression;
use flate2::write::GzEncoder;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

fn write_octal(slot: &mut [u8], val: u64) {
    let width = slot.len() - 1;
    let formatted = format!("{val:0width$o}");
    let bytes = formatted.as_bytes();
    let start = bytes.len().saturating_sub(width);
    slot[..width].copy_from_slice(&bytes[start..]);
    slot[width] = 0;
}

fn write_header<W: Write>(
    out: &mut W,
    name: &str,
    mode: u32,
    size: u64,
    is_dir: bool,
) -> io::Result<()> {
    // The size field holds eleven octal digits plus a terminator.
    if size >= 1 << 33 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file exceeds ustar size limit",
        ));
    }
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    if name_bytes.len() <= 100 {
        header[..name_bytes.len()].copy_from_slice(name_bytes);
    } else if let Some((prefix, rest)) = split_ustar(name) {
        header[..rest.len()].copy_from_slice(rest.as_bytes());
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("tar path too long: {name}"),
        ));
    }
    write_octal(&mut header[100..108], u64::from(mode));
    write_octal(&mut header[108..116], 0);
    write_octal(&mut header[116..124], 0);
    write_octal(&mut header[124..136], size);
    write_octal(&mut header[136..148], 0);
    header[148..156].fill(b' ');
    header[156] = if is_dir { b'5' } else { b'0' };
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chk = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(chk.as_bytes());
    out.write_all(&header)
}

fn split_ustar(name: &str) -> Option<(&str, &str)> {
    let trimmed = name.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 100 {
        return Some(("", trimmed));
    }
    for (idx, ch) in trimmed.char_indices().rev() {
        if ch == '/' && idx > 0 && idx <= 155 {
            let rest = &trimmed[idx + 1..];
            if !rest.is_empty() && rest.len() <= 100 {
                return Some((&trimmed[..idx], rest));
            }
        }
    }
    None
}

pub(crate) fn write_tar_gz(
    archive: &Path,
    folder_name: &str,
    entries: &[(&Path, &str, u32)],
) -> io::Result<()> {
    let file = File::create(archive)?;
    let mut gz = GzEncoder::new(file, Compression::new(6));
    write_header(&mut gz, &format!("{folder_name}/"), 0o755, 0, true)?;
    for &(src, rel, mode) in entries {
        let mut file = File::open(src)?;
        let size = file.metadata()?.len();
        let tar_path = format!("{folder_name}/{rel}");
        write_header(&mut gz, &tar_path, mode, size, false)?;
        if io::copy(&mut file, &mut gz)? != size {
            return Err(io::Error::other(format!(
                "File size changed while packaging {rel}"
            )));
        }
        let rem = (size % 512) as usize;
        if rem != 0 {
            let pad = [0u8; 512];
            gz.write_all(&pad[..512 - rem])?;
        }
    }
    gz.write_all(&[0u8; 1024])?;
    gz.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use std::fs;
    use std::io::Read;

    #[test]
    fn ustar_rejects_sizes_that_would_wrap_to_zero() {
        let mut header = Vec::new();
        assert!(write_header(&mut header, "large", 0o644, 1 << 33, false).is_err());
        assert!(header.is_empty());
        write_header(&mut header, "large", 0o644, (1 << 33) - 1, false).unwrap();
        assert_eq!(&header[124..136], b"77777777777\0");
    }

    #[test]
    fn ustar_archive_has_valid_checksums_and_payload() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("hello.txt");
        fs::write(&src, b"pure rust tar").unwrap();
        let out = dir.path().join("out.tar.gz");
        write_tar_gz(&out, "pkg", &[(&src, "hello.txt", 0o644)]).unwrap();

        let mut dec = GzDecoder::new(File::open(&out).unwrap());
        let mut raw = Vec::new();
        dec.read_to_end(&mut raw).unwrap();
        assert_eq!(raw.len() % 512, 0);
        // Verify ustar magic and header checksum on file entry (block 1).
        let hdr = &raw[512..1024];
        assert_eq!(&hdr[257..263], b"ustar\0");
        assert!(hdr.starts_with(b"pkg/hello.txt\0"));
        let stored_octal = std::str::from_utf8(&hdr[148..156])
            .unwrap()
            .trim_matches(|c| c == '\0' || c == ' ');
        let stored = u32::from_str_radix(stored_octal, 8).unwrap();
        let computed: u32 = hdr
            .iter()
            .enumerate()
            .map(|(i, &b)| {
                if (148..156).contains(&i) {
                    u32::from(b' ')
                } else {
                    u32::from(b)
                }
            })
            .sum();
        assert_eq!(stored, computed, "ustar header checksum mismatch");
        assert_eq!(&raw[1024..1024 + 13], b"pure rust tar");
    }

    #[test]
    fn split_ustar_handles_long_trailing_slash_directories() {
        let dir_a = "a".repeat(60);
        let dir_b = "b".repeat(50);
        let long_dir = format!("{dir_a}/{dir_b}/");
        assert!(long_dir.len() > 100);
        let (prefix, rest) = split_ustar(&long_dir).unwrap();
        assert_eq!(prefix, dir_a);
        assert_eq!(rest, dir_b);
        assert!(!rest.is_empty());

        // 100-byte single directory name with trailing slash fits in ustar name field.
        let exact_100 = format!("{}/", "d".repeat(100));
        assert_eq!(
            split_ustar(&exact_100),
            Some(("", "d".repeat(100).as_str()))
        );

        // >100-byte single path component without internal slash is rejected.
        let too_long_single = format!("{}/", "x".repeat(101));
        assert_eq!(split_ustar(&too_long_single), None);

        // End-to-end write_tar_gz with a >100-byte directory path writes non-empty name + prefix.
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("f.txt");
        fs::write(&src, b"ok").unwrap();
        let out = tmp.path().join("long.tar.gz");
        let folder = format!("{dir_a}/{dir_b}");
        write_tar_gz(&out, &folder, &[(&src, "f.txt", 0o644)]).unwrap();

        let mut dec = GzDecoder::new(File::open(&out).unwrap());
        let mut raw = Vec::new();
        dec.read_to_end(&mut raw).unwrap();
        let dir_hdr = &raw[..512];
        assert_eq!(dir_hdr[156], b'5');
        assert!(dir_hdr.starts_with(dir_b.as_bytes()));
        assert_eq!(dir_hdr[dir_b.len()], 0);
        assert_eq!(&dir_hdr[345..345 + dir_a.len()], dir_a.as_bytes());
    }
}
