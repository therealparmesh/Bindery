//! Embeds `assets/icon.ico` as the Windows executable icon resource (`RT_ICON` / `RT_GROUP_ICON`)
//! without external build-dependencies or `rc.exe`.
#![forbid(unsafe_code)]

use std::{env, fs, path::PathBuf};

fn push_res_entry(out: &mut Vec<u8>, type_id: u16, name_id: u16, data: &[u8]) {
    let data_size = u32::try_from(data.len()).expect("icon resource fits in u32");
    let header_size: u32 = 32;
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&header_size.to_le_bytes());
    // Type: numeric ordinal (0xFFFF, type_id)
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&type_id.to_le_bytes());
    // Name: numeric ordinal (0xFFFF, name_id)
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    // DataVersion (0), MemoryFlags (MOVEABLE | PURE | DISCARDABLE = 0x1030), LanguageId (en-US)
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x1030u16.to_le_bytes());
    out.extend_from_slice(&0x0409u16.to_le_bytes());
    // Version (0), Characteristics (0)
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn ico_to_res(ico: &[u8]) -> Vec<u8> {
    assert!(ico.len() >= 6, "assets/icon.ico is too short");
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    assert!(
        reserved == 0 && kind == 1 && count > 0,
        "invalid ICO header"
    );

    let mut res = Vec::with_capacity(ico.len() + 256);
    // 32-byte Win32 `.res` file signature header.
    res.extend_from_slice(&[
        0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0,
    ]);

    let mut group = Vec::with_capacity(6 + usize::from(count) * 14);
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&count.to_le_bytes());

    for i in 0..usize::from(count) {
        let off = 6 + i * 16;
        let entry = &ico[off..off + 16];
        let bytes_in_res = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let img_offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let icon_id = (i as u16) + 1;
        push_res_entry(
            &mut res,
            3,
            icon_id,
            &ico[img_offset..img_offset + bytes_in_res],
        );
        // GRPICONDIRENTRY: first 12 bytes of ICONDIRENTRY + 2-byte resource ID
        group.extend_from_slice(&entry[0..12]);
        group.extend_from_slice(&icon_id.to_le_bytes());
    }
    push_res_entry(&mut res, 14, 1, &group);
    res
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        let ico = fs::read("assets/icon.ico").expect("failed to read assets/icon.ico");
        let res = ico_to_res(&ico);
        let out_path =
            PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR set")).join("bindery.res");
        fs::write(&out_path, res).expect("failed to write bindery.res");
        println!("cargo:rustc-link-arg-bin=bindery={}", out_path.display());
    }
}
