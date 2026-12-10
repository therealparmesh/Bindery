//! Unlock Kindle KFX-ZIP archives containing DRMION payloads and Binary Ion vouchers.
use super::*;
use aes::Aes256;
use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use lzma_rust2::LzmaReader;
use sha2::{Digest as _, Sha256};
use std::io::Cursor;

const BVM: &[u8; 4] = b"\xe0\x01\x00\xea";
const DRMION_HEAD: &[u8; 8] = b"\xeaDRMION\xee";

const SYSTEM_SYMBOLS: &[&str] = &[
    "",
    "$ion",
    "$ion_1_0",
    "$ion_symbol_table",
    "name",
    "version",
    "imports",
    "symbols",
    "max_id",
    "$ion_shared_symbol_table",
];

const PROT_SYMBOLS: &[&str] = &[
    "com.amazon.drm.Envelope@1.0",
    "com.amazon.drm.EnvelopeMetadata@1.0",
    "size",
    "page_size",
    "encryption_key",
    "encryption_transformation",
    "encryption_voucher",
    "signing_key",
    "signing_algorithm",
    "signing_voucher",
    "com.amazon.drm.EncryptedPage@1.0",
    "cipher_text",
    "cipher_iv",
    "com.amazon.drm.Signature@1.0",
    "data",
    "com.amazon.drm.EnvelopeIndexTable@1.0",
    "length",
    "offset",
    "algorithm",
    "encoded",
    "encryption_algorithm",
    "hashing_algorithm",
    "expires",
    "format",
    "id",
    "lock_parameters",
    "strategy",
    "com.amazon.drm.Key@1.0",
    "com.amazon.drm.KeySet@1.0",
    "com.amazon.drm.PIDv3@1.0",
    "com.amazon.drm.PlainTextPage@1.0",
    "com.amazon.drm.PlainText@1.0",
    "com.amazon.drm.PrivateKey@1.0",
    "com.amazon.drm.PublicKey@1.0",
    "com.amazon.drm.SecretKey@1.0",
    "com.amazon.drm.Voucher@1.0",
    "public_key",
    "private_key",
    "com.amazon.drm.KeyPair@1.0",
    "com.amazon.drm.ProtectedData@1.0",
    "doctype",
    "com.amazon.drm.EnvelopeIndexTableOffset@1.0",
    "enddoc",
    "license_type",
    "license",
    "watermark",
    "key",
    "value",
    "com.amazon.drm.License@1.0",
    "category",
    "metadata",
    "categorized_metadata",
    "com.amazon.drm.CategorizedMetadata@1.0",
    "com.amazon.drm.VoucherEnvelope@1.0",
    "mac",
    "voucher",
    "com.amazon.drm.ProtectedData@2.0",
    "com.amazon.drm.Envelope@2.0",
    "com.amazon.drm.EnvelopeMetadata@2.0",
    "com.amazon.drm.EncryptedPage@2.0",
    "com.amazon.drm.PlainText@2.0",
    "compression_algorithm",
    "com.amazon.drm.Compressed@1.0",
    "page_index_table",
    "com.amazon.drm.VoucherEnvelope@2.0",
    "com.amazon.drm.VoucherEnvelope@3.0",
    "com.amazon.drm.VoucherEnvelope@4.0",
    "com.amazon.drm.VoucherEnvelope@5.0",
    "com.amazon.drm.VoucherEnvelope@6.0",
    "com.amazon.drm.VoucherEnvelope@7.0",
    "com.amazon.drm.VoucherEnvelope@8.0",
    "com.amazon.drm.VoucherEnvelope@9.0",
    "com.amazon.drm.VoucherEnvelope@10.0",
    "com.amazon.drm.VoucherEnvelope@11.0",
    "com.amazon.drm.VoucherEnvelope@12.0",
    "com.amazon.drm.VoucherEnvelope@13.0",
    "com.amazon.drm.VoucherEnvelope@14.0",
    "com.amazon.drm.VoucherEnvelope@15.0",
    "com.amazon.drm.VoucherEnvelope@16.0",
    "com.amazon.drm.VoucherEnvelope@17.0",
    "com.amazon.drm.VoucherEnvelope@18.0",
    "com.amazon.drm.VoucherEnvelope@19.0",
    "com.amazon.drm.VoucherEnvelope@20.0",
    "com.amazon.drm.VoucherEnvelope@21.0",
    "com.amazon.drm.VoucherEnvelope@22.0",
    "com.amazon.drm.VoucherEnvelope@23.0",
    "com.amazon.drm.VoucherEnvelope@24.0",
    "com.amazon.drm.VoucherEnvelope@25.0",
    "com.amazon.drm.VoucherEnvelope@26.0",
    "com.amazon.drm.VoucherEnvelope@27.0",
    "com.amazon.drm.VoucherEnvelope@28.0",
    "com.amazon.drm.VoucherEnvelope@9708.0",
    "com.amazon.drm.VoucherEnvelope@1031.0",
    "com.amazon.drm.VoucherEnvelope@2069.0",
    "com.amazon.drm.VoucherEnvelope@9041.0",
    "com.amazon.drm.VoucherEnvelope@3646.0",
    "com.amazon.drm.VoucherEnvelope@6052.0",
    "com.amazon.drm.VoucherEnvelope@9479.0",
    "com.amazon.drm.VoucherEnvelope@9888.0",
    "com.amazon.drm.VoucherEnvelope@4648.0",
    "com.amazon.drm.VoucherEnvelope@5683.0",
];

fn obfuscation_entry(version: u32) -> Option<(usize, &'static [u8])> {
    Some(match version {
        2 => (0x05, b"Antidisestablishmentarianism"),
        3 => (0x08, b"Floccinaucinihilipilification"),
        4 => (
            0x07,
            b">\x14\x0c\x12\x10-\x13&\x18U\x1d\x05Rlt\x03!\x19\x1b\x13\x04]Y\x19,\t\x1b",
        ),
        5 => (
            0x06,
            b"~\x18~\x16J\\\x18\x10\x05\x0b\x07\t\x0cZ\r|\x1c\x15\x1d\x11>,\x1b\x0e\x03\"4\x1b\x01",
        ),
        6 => (
            0x09,
            b"3h\x055\x03[^>\x19\x1c\x08\x1b\rtm4\x02Rp\x0c\x16B\n",
        ),
        7 => (
            0x05,
            b"\x10\x1bJ\x18\nh!\x10\"\x03>Z'\r\x01]W\x06\x1c\x1e?\x0f\x13",
        ),
        8 => (
            0x09,
            b"K\x0c6\x1d\x1a\x17pO}Rk\x1d'w1^\x1f$\x1c{C\x02Q\x06\x1d`",
        ),
        9 => (
            0x05,
            b"X.\x0eW\x1c*K\x12\x12\t\n\n\x17Wx\x01\x02Yf\x0f\x18\x1bVXPi\x01",
        ),
        10 => (
            0x07,
            b"z3\n\x039\x12\x13`\x06=v;\x02MTK\x1e%}L\x1c\x1f\x15\x0c\x11\x02\x0c\n8\x17p",
        ),
        11 => (
            0x05,
            b"L=\nhVm\x07go\n6\x14\x06\x16L\r\x02\x0b\x0c\x1b\x04#p\t",
        ),
        12 => (
            0x06,
            b";n\x1d\rl\x13\x1c\x13\x16p\x14\x07U\x0c\x1f\x19w\x16\x16\x1d5T",
        ),
        13 => (0x07, b"I\x05\t\x08\x03r)\x01$N\x0fr3n\x0b062D\x0f\x13"),
        14 => (
            0x05,
            b"\x03\x02\x1c9\x19\x15\x15q\x1057\x08\x16\x0cF\x1b.Fw\x01\x12\x03\x13\x02\x17S'hk6",
        ),
        15 => (
            0x0A,
            b"&,4B\x1dcI\x0bU\x03I\x07\x04\x1c\t\x05c\x07%ws\x0cj\t\x1a\x08\x0f",
        ),
        16 => (
            0x0A,
            b"\x06\x18`h;b><\x06PqR\x02Zc\x034\n\x16\x1e\x18\x06#e",
        ),
        17 => (
            0x07,
            b"y\r\x12\x08fw.[\x02\t\n\x13\x11\x0c\x11b\x1e8L\x10(\x13<Jx6c\x0f",
        ),
        18 => (
            0x07,
            b"I\x0b\x0e;\x19\x1aIa\x10s\x19g\\\x1b\x11!\x18yf\x0f\t\x1d7[bSp\x03",
        ),
        19 => (
            0x05,
            b"\n6>)N\x02\x188\x016s\x13\x14\x1b\x16jeN\n\x146\x04\x18\x1c\x0c\x19\x1f,\x02]",
        ),
        20 => (
            0x08,
            b"_\r\x01\x12]\\\x14*\x17i\x14\r\t!\x1e;~hZ\x12jK\x17\x1e*1",
        ),
        21 => (
            0x07,
            b"e\x1d\x19|\ty\x1di|N\x13\x0e\x04\x1bj<h\x13\x15k\x12\x08=\x1f\x16~\x13l",
        ),
        22 => (
            0x08,
            b"?\x17yi$k7Pc\tEo\x0c\x07\x07\t\x1f,*i\x12\x0cI0\x10I\x1a?2\x04",
        ),
        23 => (
            0x08,
            b"\x16+db\x13\x04\x18\rc%\x14\x17\x0f\x13F\x0c[\t9\x1ay\x01\x1eH",
        ),
        24 => (0x06, b"|6\\\x1a\r\x10\nP\x07\x0fu\x1f\t;\rr`uv\\~55\x11]N"),
        25 => (
            0x09,
            b"\x07\x14w\x1e;^y\x01:\x08\x07\x1fr\tU#j\x16\x12\x1eB\x04\x16=\x06fZ\x07\x02\x06",
        ),
        26 => (
            0x06,
            b"\x03IL\x1e\"K\x1f\x0f\x1fp0\x01`X\x02z0`\x03\x0eN\x07",
        ),
        27 => (
            0x07,
            b"Xk\x10y\x02\x18\x10\x17\x1d,\x0e\x05e\x10\x15\"e\x0fh(\x06s\x1c\x08I\x0c\x1b\x0e",
        ),
        28 => (
            0x0A,
            b"6P\x1bs\x0f\x06V.\x1cM\x14\x02\n\x1b\x07{P0:\x18zaU\x05",
        ),
        _ => return None,
    })
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..32].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn aes256_cbc_decrypt(key: &[u8; 32], iv: [u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err("Invalid AES-256 ciphertext length".into());
    }
    let cipher = Aes256::new_from_slice(key).map_err(|_| "Invalid AES-256 key")?;
    let mut out = data.to_vec();
    let mut prev = iv;
    for block in out.as_chunks_mut::<16>().0 {
        let saved = *block;
        cipher.decrypt_block(GenericArray::from_mut_slice(block));
        for (b, p) in block.iter_mut().zip(prev) {
            *b ^= p;
        }
        prev = saved;
    }
    unpad(&mut out)?;
    Ok(out)
}

fn obfuscate1(secret: &[u8], version: u32) -> Option<Vec<u8>> {
    if version == 1 {
        return Some(secret.to_vec());
    }
    let (magic, word) = obfuscation_entry(version)?;
    let mut padded = secret.to_vec();
    if !padded.len().is_multiple_of(magic) {
        padded.resize(padded.len() + (magic - padded.len() % magic), 0);
    }
    let wordhash = Sha256::digest(word);
    let stride = padded.len() / magic;
    let mut out = vec![0u8; padded.len()];
    for (i, &b) in padded.iter().enumerate() {
        let idx = i / stride + magic * (i % stride);
        out[idx] = b ^ wordhash[idx % 16];
    }
    Some(out)
}

fn obfuscate2(secret: &[u8], version: u32) -> Option<Vec<u8>> {
    if version == 1 {
        return Some(secret.to_vec());
    }
    let (magic, word) = obfuscation_entry(version)?;
    let mut padded = secret.to_vec();
    if !padded.len().is_multiple_of(magic) {
        padded.resize(padded.len() + (magic - padded.len() % magic), 0);
    }
    let padlen = padded.len();
    let mut shuffled = vec![0u8; padlen];
    for (counter, &b) in padded.iter().enumerate() {
        let ivar2 = (padlen / 2) + magic + counter - 1 - 2 * (counter % magic);
        shuffled[ivar2 % padlen] = b;
    }
    let wordhash = &Sha256::digest(word)[16..];
    for (i, b) in shuffled.iter_mut().enumerate() {
        *b ^= wordhash[i % 16];
    }
    Some(shuffled)
}

fn obfuscate3(secret: &[u8], version: u32) -> Option<Vec<u8>> {
    if version == 1 {
        return Some(secret.to_vec());
    }
    let (magic, word) = obfuscation_entry(version)?;
    let mut padded = secret.to_vec();
    if !padded.len().is_multiple_of(magic) {
        padded.resize(padded.len() + (magic - padded.len() % magic), 0);
    }
    let padlen = padded.len();
    let divs = padlen / magic;
    let mut shuffled = vec![0u8; padlen];
    let mut cntr = 0usize;
    let mut offset = 0usize;
    let total = (magic - 1) + divs;
    while offset < total {
        if offset & 1 == 0 {
            let mut ivar3 = if offset < divs { 0 } else { offset - divs + 1 };
            let mut uvar4: isize = if offset < divs {
                offset as isize
            } else {
                (divs - 1) as isize
            };
            if uvar4 >= 0 {
                let mut ivar5 = (uvar4 as usize) * magic;
                let mut index = padlen - 1 - cntr;
                while ivar3 < magic {
                    shuffled[index] = padded[ivar3 + ivar5];
                    ivar3 += 1;
                    cntr += 1;
                    uvar4 -= 1;
                    if uvar4 < 0 {
                        break;
                    }
                    ivar5 -= magic;
                    index = index.saturating_sub(1);
                }
            }
        } else {
            let mut ivar3 = if offset < magic {
                0
            } else {
                offset - magic + 1
            };
            if ivar3 < divs {
                let mut uvar4: isize = if offset < magic {
                    offset as isize
                } else {
                    (magic - 1) as isize
                };
                let mut index = padlen - 1 - cntr;
                let mut ivar5 = ivar3 * magic;
                while uvar4 >= 0 && ivar3 < divs {
                    shuffled[index] = padded[(uvar4 as usize) + ivar5];
                    ivar3 += 1;
                    cntr += 1;
                    uvar4 -= 1;
                    if ivar3 >= divs {
                        break;
                    }
                    ivar5 += magic;
                    index = index.saturating_sub(1);
                }
            }
        }
        offset += 1;
    }
    let wordhash = Sha256::digest(word);
    for (i, b) in shuffled.iter_mut().enumerate() {
        *b ^= wordhash[i % 16];
    }
    Some(shuffled)
}

#[derive(Debug, Clone)]
enum IonValue {
    Null,
    Int(u64),
    Symbol,
    String(String),
    Blob(Vec<u8>),
    List(Vec<IonItem>),
    Struct(Vec<(String, IonItem)>),
}

#[derive(Debug, Clone)]
struct IonItem {
    annotations: Vec<String>,
    value: IonValue,
}

impl IonItem {
    fn type_name(&self) -> &str {
        self.annotations.first().map(String::as_str).unwrap_or("")
    }
}

struct IonReader<'a> {
    data: &'a [u8],
    pos: usize,
    symbols: Vec<String>,
}

impl<'a> IonReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        let symbols = SYSTEM_SYMBOLS.iter().map(|s| (*s).to_owned()).collect();
        Self {
            data,
            pos: 0,
            symbols,
        }
    }

    fn sym(&self, sid: usize) -> String {
        self.symbols.get(sid).cloned().unwrap_or_default()
    }

    fn read_u8(&mut self) -> Result<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or("Unexpected EOF in Ion stream")?;
        self.pos += 1;
        Ok(b)
    }

    fn end(&self, n: usize) -> Result<usize> {
        self.pos
            .checked_add(n)
            .filter(|end| *end <= self.data.len())
            .ok_or_else(|| "Unexpected EOF in Ion payload".into())
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.end(n)?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_var_uint(&mut self) -> Result<usize> {
        let mut val = 0usize;
        for _ in 0..8 {
            let b = self.read_u8()?;
            val = val.checked_mul(128).ok_or("Ion VarUInt overflow")? | usize::from(b & 0x7F);
            if b & 0x80 != 0 {
                return Ok(val);
            }
        }
        Err("Ion VarUInt overflow".into())
    }

    fn read_uint(&mut self, len: usize) -> Result<u64> {
        let bytes = self.read_bytes(len)?;
        let mut val = 0u64;
        for &b in bytes {
            val = val.checked_mul(256).ok_or("Ion integer overflow")? | u64::from(b);
        }
        Ok(val)
    }

    fn read_len(&mut self, low: u8) -> Result<Option<usize>> {
        if low == 0xF {
            Ok(None)
        } else if low == 0xE {
            Ok(Some(self.read_var_uint()?))
        } else {
            Ok(Some(usize::from(low)))
        }
    }

    fn parse_all(&mut self) -> Result<Vec<IonItem>> {
        let mut items = Vec::new();
        while self.pos < self.data.len() {
            if self.data[self.pos..].starts_with(BVM) {
                self.pos += 4;
                self.symbols = SYSTEM_SYMBOLS.iter().map(|s| (*s).to_owned()).collect();
                continue;
            }
            let item = self.read_item(0)?;
            if item.type_name() == "$ion_symbol_table" {
                self.apply_symbol_table(&item.value)?;
                continue;
            }
            items.push(item);
        }
        Ok(items)
    }

    fn apply_symbol_table(&mut self, val: &IonValue) -> Result<()> {
        const MAX_SYMBOLS: usize = 65536;
        let IonValue::Struct(fields) = val else {
            return Ok(());
        };
        let mut imports_found = false;
        let mut new_syms: Vec<String> = Vec::new();
        for (name, item) in fields {
            if name == "imports"
                && let IonValue::List(list) = &item.value
            {
                imports_found = true;
                self.symbols = SYSTEM_SYMBOLS.iter().map(|s| (*s).to_owned()).collect();
                for entry in list {
                    if let IonValue::Struct(imp) = &entry.value {
                        let mut table_name = "";
                        let mut max_id = 0usize;
                        for (k, v) in imp {
                            if k == "name"
                                && let IonValue::String(s) = &v.value
                            {
                                table_name = s;
                            } else if k == "max_id"
                                && let IonValue::Int(n) = &v.value
                            {
                                max_id = usize::try_from(*n)?;
                            }
                        }
                        if max_id > MAX_SYMBOLS - self.symbols.len() {
                            return Err("Ion symbol table exceeds size limit".into());
                        }
                        let end = self.symbols.len() + max_id;
                        if table_name == "ProtectedData" {
                            self.symbols
                                .extend(PROT_SYMBOLS.iter().take(max_id).map(|s| (*s).to_owned()));
                        }
                        self.symbols.resize_with(end, String::new);
                    }
                }
            } else if name == "symbols"
                && let IonValue::List(list) = &item.value
            {
                for entry in list {
                    if new_syms.len() >= MAX_SYMBOLS {
                        return Err("Ion symbol table exceeds size limit".into());
                    }
                    new_syms.push(match &entry.value {
                        IonValue::String(s) => s.clone(),
                        _ => String::new(),
                    });
                }
            }
        }
        if !imports_found {
            self.symbols = SYSTEM_SYMBOLS.iter().map(|s| (*s).to_owned()).collect();
        }
        if new_syms.len() > MAX_SYMBOLS - self.symbols.len() {
            return Err("Ion symbol table exceeds size limit".into());
        }
        self.symbols.extend(new_syms);
        Ok(())
    }

    fn read_item(&mut self, depth: usize) -> Result<IonItem> {
        if depth >= 64 {
            return Err("Ion nesting exceeds limit".into());
        }
        let head = self.read_u8()?;
        let tid = head >> 4;
        let low = head & 0x0F;
        if tid == 0xE {
            let total_len = self
                .read_len(low)?
                .ok_or("Invalid null annotation wrapper")?;
            let end = self.end(total_len)?;
            let annot_len = self.read_var_uint()?;
            let annot_end = self.end(annot_len)?;
            if annot_end >= end {
                return Err("Invalid Ion annotation length".into());
            }
            let mut annotations = Vec::new();
            while self.pos < annot_end {
                let sid = self.read_var_uint()?;
                annotations.push(self.sym(sid));
            }
            if self.pos != annot_end {
                return Err("Invalid Ion annotation length".into());
            }
            let inner = self.read_item(depth + 1)?;
            if self.pos != end {
                return Err("Invalid Ion wrapper length".into());
            }
            return Ok(IonItem {
                annotations,
                value: inner.value,
            });
        }
        let value = match tid {
            0 => {
                if let Some(n) = self.read_len(low)? {
                    self.read_bytes(n)?;
                }
                IonValue::Null
            }
            1 => IonValue::Int(u64::from(low == 1)),
            2 => match self.read_len(low)? {
                None => IonValue::Null,
                Some(n) => IonValue::Int(self.read_uint(n)?),
            },
            3..=6 => {
                if let Some(n) = self.read_len(low)? {
                    self.read_bytes(n)?;
                }
                IonValue::Null
            }
            7 => match self.read_len(low)? {
                None => IonValue::Null,
                Some(n) => {
                    let sid = self.read_uint(n)? as usize;
                    let _ = self.sym(sid);
                    IonValue::Symbol
                }
            },
            8 => match self.read_len(low)? {
                None => IonValue::Null,
                Some(n) => {
                    let bytes = self.read_bytes(n)?;
                    IonValue::String(String::from_utf8(bytes.to_vec())?)
                }
            },
            9 | 0xA => match self.read_len(low)? {
                None => IonValue::Null,
                Some(n) => IonValue::Blob(self.read_bytes(n)?.to_vec()),
            },
            0xB | 0xC => match self.read_len(low)? {
                None => IonValue::Null,
                Some(n) => {
                    let end = self.end(n)?;
                    let mut items = Vec::new();
                    while self.pos < end {
                        items.push(self.read_item(depth + 1)?);
                    }
                    if self.pos != end {
                        return Err("Invalid Ion list length".into());
                    }
                    IonValue::List(items)
                }
            },
            0xD => {
                let len = if low == 1 {
                    Some(self.read_var_uint()?)
                } else {
                    self.read_len(low)?
                };
                match len {
                    None => IonValue::Null,
                    Some(n) => {
                        let end = self.end(n)?;
                        let mut fields = Vec::new();
                        while self.pos < end {
                            let sid = self.read_var_uint()?;
                            let name = self.sym(sid);
                            let val = self.read_item(depth + 1)?;
                            fields.push((name, val));
                        }
                        if self.pos != end {
                            return Err("Invalid Ion struct length".into());
                        }
                        IonValue::Struct(fields)
                    }
                }
            }
            _ => return Err(format!("Unsupported Ion type id {tid}").into()),
        };
        Ok(IonItem {
            annotations: Vec::new(),
            value,
        })
    }
}

fn archive_key(zip: &mut Archive, names: &[String], pids: &[&str]) -> Result<Zeroizing<Vec<u8>>> {
    for name in names {
        let data = bounded(zip.by_name(name)?, MEMBER_LIMIT)?;
        if !data.starts_with(BVM) {
            continue;
        }
        if let Ok(items) = IonReader::new(&data).parse_all()
            && let Some(envelope) = items.iter().find(|item| {
                item.type_name()
                    .starts_with("com.amazon.drm.VoucherEnvelope@")
            })
        {
            return decrypt_voucher(envelope, pids);
        }
    }
    Err("KFX archive contains encrypted DRMION without a readable DRM voucher".into())
}

fn decrypt_voucher(envelope: &IonItem, pids: &[&str]) -> Result<Zeroizing<Vec<u8>>> {
    let ver_str = envelope
        .type_name()
        .strip_prefix("com.amazon.drm.VoucherEnvelope@")
        .and_then(|s| s.strip_suffix(".0"))
        .ok_or("Invalid VoucherEnvelope version")?;
    let version: u32 = ver_str.parse()?;

    let IonValue::Struct(env_fields) = &envelope.value else {
        return Err("Invalid VoucherEnvelope struct".into());
    };
    let mut voucher_blob = None;
    let mut enc_alg = String::new();
    let mut enc_trans = String::new();
    let mut hash_alg = String::new();
    let mut lock_params = Vec::new();

    for (name, item) in env_fields {
        if name == "voucher"
            && let IonValue::Blob(b) = &item.value
        {
            voucher_blob = Some(b.as_slice());
        } else if name == "strategy"
            && item.type_name() == "com.amazon.drm.PIDv3@1.0"
            && let IonValue::Struct(sfields) = &item.value
        {
            for (k, v) in sfields {
                match (k.as_str(), &v.value) {
                    ("encryption_algorithm", IonValue::String(s)) => enc_alg = s.clone(),
                    ("encryption_transformation", IonValue::String(s)) => enc_trans = s.clone(),
                    ("hashing_algorithm", IonValue::String(s)) => hash_alg = s.clone(),
                    ("lock_parameters", IonValue::List(list)) => {
                        for lp in list {
                            if let IonValue::String(s) = &lp.value {
                                lock_params.push(s.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    lock_params.sort();

    let voucher_blob = voucher_blob.ok_or("Missing KFX voucher payload")?;
    let v_items = IonReader::new(voucher_blob).parse_all()?;
    let voucher = v_items
        .iter()
        .find(|it| it.type_name() == "com.amazon.drm.Voucher@1.0")
        .ok_or("Missing inner KFX Voucher")?;
    let IonValue::Struct(vfields) = &voucher.value else {
        return Err("Invalid inner KFX Voucher".into());
    };
    let mut cipher_iv = None;
    let mut cipher_text = None;
    for (k, v) in vfields {
        if k == "cipher_iv"
            && let IonValue::Blob(b) = &v.value
        {
            cipher_iv = Some(b.as_slice());
        } else if k == "cipher_text"
            && let IonValue::Blob(b) = &v.value
        {
            cipher_text = Some(b.as_slice());
        }
    }
    let iv: [u8; 16] = cipher_iv
        .and_then(|b| b.get(..16))
        .ok_or("Missing KFX cipher_iv")?
        .try_into()?;
    let ct = cipher_text.ok_or("Missing KFX cipher_text")?;

    for pid in std::iter::once("").chain(pids.iter().copied()) {
        let Some((dsn_len, _)) = [
            (0, 0),
            (16, 0),
            (16, 40),
            (32, 0),
            (32, 40),
            (40, 0),
            (40, 40),
        ]
        .into_iter()
        .find(|(d, s)| pid.len() == d + s) else {
            continue;
        };
        if !pid.is_ascii() {
            continue;
        }
        let dsn = &pid[..dsn_len];
        let secret = &pid[dsn_len..];

        let mut shared = format!("PIDv3{enc_alg}{enc_trans}{hash_alg}").into_bytes();
        let mut unknown = false;
        for param in &lock_params {
            if param == "ACCOUNT_SECRET" {
                shared.extend_from_slice(b"ACCOUNT_SECRET");
                shared.extend_from_slice(secret.as_bytes());
            } else if param == "CLIENT_ID" {
                shared.extend_from_slice(b"CLIENT_ID");
                shared.extend_from_slice(dsn.as_bytes());
            } else {
                unknown = true;
                break;
            }
        }
        if unknown {
            continue;
        }

        for shared_secret in [
            obfuscate1(&shared, version),
            obfuscate2(&shared, version),
            obfuscate3(&shared, version),
        ]
        .into_iter()
        .flatten()
        {
            let key = hmac_sha256(&shared_secret, b"PIDv3");
            let Ok(plain) = aes256_cbc_decrypt(&key, iv, ct) else {
                continue;
            };
            let Ok(key_items) = IonReader::new(&plain).parse_all() else {
                continue;
            };
            let Some(keyset) = key_items
                .iter()
                .find(|it| it.type_name() == "com.amazon.drm.KeySet@1.0")
            else {
                continue;
            };
            if let IonValue::List(entries) = &keyset.value {
                for entry in entries {
                    if entry.type_name() == "com.amazon.drm.SecretKey@1.0"
                        && let IonValue::Struct(kfields) = &entry.value
                    {
                        for (fk, fv) in kfields {
                            if fk == "encoded"
                                && let IonValue::Blob(encoded) = &fv.value
                            {
                                return Ok(Zeroizing::new(encoded.clone()));
                            }
                        }
                    }
                }
            }
        }
    }
    Err("The supplied KFX key did not unlock this book's DRM voucher".into())
}

fn decrypt_drmion(data: &[u8], secret_key: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 16 || !data.starts_with(DRMION_HEAD) {
        return Err("Invalid DRMION header".into());
    }
    let body = &data[8..data.len() - 8];
    let items = IonReader::new(body).parse_all()?;
    let mut out = Vec::new();
    for item in items {
        if item.type_name() == "enddoc" {
            break;
        }
        if !matches!(
            item.type_name(),
            "com.amazon.drm.Envelope@1.0" | "com.amazon.drm.Envelope@2.0"
        ) {
            continue;
        }
        let IonValue::List(parts) = item.value else {
            continue;
        };
        for part in parts {
            let is_enc = matches!(
                part.type_name(),
                "com.amazon.drm.EncryptedPage@1.0" | "com.amazon.drm.EncryptedPage@2.0"
            );
            let is_plain = matches!(
                part.type_name(),
                "com.amazon.drm.PlainText@1.0" | "com.amazon.drm.PlainText@2.0"
            );
            if !is_enc && !is_plain {
                continue;
            }
            let IonValue::Struct(fields) = part.value else {
                return Err("Invalid KFX page".into());
            };
            let mut decompress = false;
            let mut payload = None;
            let mut iv = None;
            for (k, v) in fields {
                if v.type_name() == "com.amazon.drm.Compressed@1.0" {
                    decompress = true;
                }
                match (k.as_str(), v.value) {
                    ("cipher_text", IonValue::Blob(b)) | ("data", IonValue::Blob(b)) => {
                        payload = Some(b);
                    }
                    ("cipher_iv", IonValue::Blob(b)) => iv = Some(b),
                    _ => {}
                }
            }
            let mut msg = payload.ok_or("Missing KFX page content")?;
            if is_enc {
                let iv_arr: [u8; 16] = iv
                    .as_deref()
                    .and_then(|b| b.get(..16))
                    .ok_or("Missing EncryptedPage IV")?
                    .try_into()?;
                let k16 = secret_key
                    .get(..16)
                    .ok_or("Invalid KFX content secret key")?;
                aes_blocks(k16, &mut msg, Some(iv_arr))?;
                unpad(&mut msg)?;
            }
            if decompress {
                if msg.first().copied() != Some(0) {
                    return Err("Unsupported KFX LZMA filter flag".into());
                }
                let reader = LzmaReader::new_mem_limit(Cursor::new(&msg[1..]), 128 * 1024, None)?;
                msg = bounded(reader, MEMBER_LIMIT - out.len() as u64)?;
            } else if msg.len() as u64 > MEMBER_LIMIT - out.len() as u64 {
                return Err("Decoded KFX member exceeds size limit".into());
            }
            out.extend_from_slice(&msg);
        }
    }
    if out.is_empty() {
        return Err("No readable pages in KFX member".into());
    }
    Ok(out)
}

pub(super) fn unlock(input: &Path, key: &[u8]) -> Result<TempPath> {
    let text = std::str::from_utf8(key)?;
    let pids: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut zip = ZipArchive::new(File::open(input)?)?;
    let names: Vec<String> = zip
        .file_names()
        .map(|r| r.map(|n| n.into_owned()))
        .collect::<zip::result::ZipResult<_>>()?;

    let mut voucher_key: Option<Zeroizing<Vec<u8>>> = None;
    let mut temp = temporary(".kfx-zip")?;
    let mut out = ZipWriter::new(temp.as_file_mut());
    out.set_raw_comment(zip.comment().into())?;
    for name in &names {
        let item = zip.by_name(name)?;
        let mut opts = SimpleFileOptions::default().compression_method(item.compression());
        if let Some(time) = item.last_modified() {
            opts = opts.last_modified_time(time);
        }
        let data = bounded(item, MEMBER_LIMIT)?;
        if !data.starts_with(DRMION_HEAD) {
            out.raw_copy_file(zip.by_name(name)?)?;
            continue;
        }
        let key = match voucher_key.as_deref() {
            Some(key) => key,
            None => voucher_key
                .insert(archive_key(&mut zip, &names, &pids)?)
                .as_slice(),
        };
        let plain = decrypt_drmion(&data, key)?;
        out.start_file(name, opts)?;
        out.write_all(&plain)?;
    }
    out.finish()?;
    temp.as_file().sync_all()?;
    Ok(temp.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obfuscate_v1_is_identity_and_higher_versions_pad_and_transform() {
        let secret = b"PIDv3AESCBCSHA256CLIENT_IDA1B2C3D4E5F60708";
        assert_eq!(obfuscate1(secret, 1).unwrap(), secret);
        assert_eq!(obfuscate2(secret, 1).unwrap(), secret);
        assert_eq!(obfuscate3(secret, 1).unwrap(), secret);

        for ver in [2u32, 3, 14, 28] {
            let o1 = obfuscate1(secret, ver).unwrap();
            let o2 = obfuscate2(secret, ver).unwrap();
            let o3 = obfuscate3(secret, ver).unwrap();
            assert_ne!(o1.as_slice(), secret);
            assert_eq!(o1.len(), o2.len());
            assert_eq!(o1.len(), o3.len());
            assert_ne!(o1, o2);
        }
        assert!(obfuscate1(secret, 999).is_none());
    }

    #[test]
    fn ion_reader_decodes_bvm_strings_ints_blobs_and_structs() {
        // BVM + annotated struct { name(4): "ok", version(5): 7 }
        let mut raw = BVM.to_vec();
        // struct body: field 4 (0x84) + str "ok" (0x82, 'o', 'k') + field 5 (0x85) + uint 7 (0x21, 0x07)
        let body = [0x84, 0x82, b'o', b'k', 0x85, 0x21, 0x07];
        raw.push((0xD << 4) | body.len() as u8);
        raw.extend_from_slice(&body);
        let mut reader = IonReader::new(&raw);
        let items = reader.parse_all().unwrap();
        assert_eq!(items.len(), 1);
        let IonValue::Struct(fields) = &items[0].value else {
            panic!("expected struct");
        };
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].0, "name");
        assert!(matches!(&fields[0].1.value, IonValue::String(s) if s == "ok"));
        assert_eq!(fields[1].0, "version");
        assert!(matches!(fields[1].1.value, IonValue::Int(7)));
    }

    #[test]
    fn ion_reader_rejects_truncated_varuint() {
        let mut raw = BVM.to_vec();
        raw.push(0x8E); // string with varuint length, missing terminator
        raw.push(0x01);
        let mut reader = IonReader::new(&raw);
        assert!(reader.parse_all().is_err());
    }
}
