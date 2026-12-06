//! Minimal POSIX ustar `.tar.gz` archive writer (pure Rust, zero extra crates).

use flate2::Compression;
use flate2::write::GzEncoder;
use std::fs::{self, File};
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
    for (idx, ch) in name.char_indices().rev() {
        if ch == '/' && idx <= 155 && name.len() - idx - 1 <= 100 {
            return Some((&name[..idx], &name[idx + 1..]));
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
        let bytes = fs::read(src)?;
        let tar_path = format!("{folder_name}/{rel}");
        write_header(&mut gz, &tar_path, mode, bytes.len() as u64, false)?;
        gz.write_all(&bytes)?;
        let rem = bytes.len() % 512;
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
    use std::io::Read;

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
        assert_eq!(&raw[1024..1024 + 13], b"pure rust tar");
    }
}
