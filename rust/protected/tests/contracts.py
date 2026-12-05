"""Compare portable book imports on synthetic, locally generated editions and keys."""
import base64
import contextlib
import hashlib
import hmac
import io
import json
import lzma
import os
import sqlite3
import struct
import subprocess
import sys
import tempfile
import types
import uuid
import zipfile
import zlib
from pathlib import Path
from xml.etree import ElementTree as ET

from Crypto.Cipher import AES, ARC4, DES, PKCS1_v1_5
from Crypto.PublicKey import RSA
from Crypto.Util.Padding import pad

if "Crypto.Util.py3compat" not in sys.modules:
    _py3compat = types.ModuleType("Crypto.Util.py3compat")
    _py3compat.bchr = lambda x: bytes([x])
    sys.modules["Crypto.Util.py3compat"] = _py3compat

REF = Path(os.environ["DEDRM_REFERENCE"])
sys.path.insert(0, str(REF / "DeDRM_plugin"))
package = types.ModuleType("reference_dedrm")
package.__path__ = [str(REF / "DeDRM_plugin")]
sys.modules[package.__name__] = package
from reference_dedrm import erdr2pml, ineptepub, ineptpdf, ion as ref_ion, mobidedrm
sys.modules["ion"] = ref_ion
from reference_dedrm import kfxdedrm
sys.path.insert(0, str(REF / "Obok_plugin"))
from obok import obok

CASES = [
    "adobe",
    "hardened",
    "passhash",
    "wrong-adobe",
    "kobo",
    "kobo-clear",
    "kobo-list",
    "wrong-kobo",
    "mobi",
    "kf8",
    "wrong-pid",
    "pdf-rc4",
    "pdf-aes128",
    "pdf-aes256",
    "wrong-pdf",
    "pdf-adept",
    "pdf-adept-hardened",
    "pdf-nook",
    "wrong-pdf-adept",
    "ereader-v272",
    "ereader-v260",
    "wrong-ereader",
    "kfx-plain",
    "kfx-lzma",
    "wrong-kfx",
]
PAYLOAD = b'<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p>A purchased test edition.</p></body></html>'
MEMBERS = {
    "mimetype": b"application/epub+zip",
    "META-INF/container.xml": b'<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
    "book.opf": b'<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="i"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="i">demo1</dc:identifier><dc:title>Test edition</dc:title><dc:creator>Test Author</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>',
    "chapter.xhtml": PAYLOAD,
    "assets/image.bin": b"second resource",
    "assets/font.otf": b"unchanged font",
}


def archive(path, members):
    with zipfile.ZipFile(path, "w") as z:
        for name, data in members.items():
            z.writestr(name, data)


def fingerprint(path):
    with zipfile.ZipFile(path) as z:
        values = {}
        for n in sorted(z.namelist()):
            raw = z.read(n)
            if n == "META-INF/encryption.xml":
                values[n] = sorted(
                    e.attrib.get("URI", "")
                    for e in ET.fromstring(raw).iter()
                    if "URI" in e.attrib
                )
            else:
                values[n] = hashlib.sha256(raw).hexdigest()
        return values


def _pdf_obj_key(bookkey, objid, genno=0):
    raw = bookkey + struct.pack("<I", objid)[:3] + struct.pack("<H", genno)
    return hashlib.md5(raw).digest()[: min(len(bookkey) + 5, 16)]


def _build_ebx_pdf(dest, rights_xml, bookkey):
    deflated = zlib.compress(rights_xml)[2:-4]
    license_b64 = base64.b64encode(deflated)
    info_key = _pdf_obj_key(bookkey, 4, 0)
    enc_title = ARC4.new(info_key).encrypt(b"Test edition").hex().upper().encode()
    enc_author = ARC4.new(info_key).encrypt(b"Test Author").hex().upper().encode()
    objects = [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 210 297] >>\nendobj\n",
        b"4 0 obj\n<< /Title <" + enc_title + b"> /Author <" + enc_author + b"> >>\nendobj\n",
        b"5 0 obj\n<< /Filter /EBX_HANDLER /V 2 /Length 128 /ADEPT_LICENSE <"
        + license_b64.hex().upper().encode()
        + b"> >>\nendobj\n",
    ]
    buf = bytearray(b"%PDF-1.4\n")
    offsets = [0]
    for obj in objects:
        offsets.append(len(buf))
        buf.extend(obj)
    xref_pos = len(buf)
    buf.extend(f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode())
    for off in offsets[1:]:
        buf.extend(f"{off:010d} 00000 n \n".encode())
    buf.extend(
        f"trailer\n<< /Size {len(offsets)} /Root 1 0 R /Info 4 0 R /Encrypt 5 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode()
    )
    dest.write_bytes(buf)


def _shuffle(data, shuf):
    r = bytearray(len(data))
    j = 0
    for i in range(len(data)):
        j = (j + shuf) % len(data)
        r[i] = data[j]
    return bytes(r)


def _build_ereader_pdb(dest, version, user_key):
    content_key = bytes(range(10, 18))
    page_text = b"\\pA purchased eReader edition with high ascii \xe9."
    zpage = zlib.compress(page_text)
    pad_len = (8 - (len(zpage) % 8)) % 8
    enc_page = DES.new(erdr2pml.fixKey(content_key), DES.MODE_ECB).encrypt(
        zpage + b"\x00" * pad_len
    )
    cookie_key = enc_page[:8]
    r = bytearray(0xF8)
    subver = 13 if version == 260 else 0
    struct.pack_into(">H", r, 0, subver)
    struct.pack_into(">H", r, 2, 2)  # num_text_pages = 2 - 1 = 1
    reqd_flags = (1 << 9) | (1 << 7) | (1 << 10)
    struct.pack_into(">L", r, 4, reqd_flags)
    struct.pack_into(">H", r, 24, 2)  # first_image_page
    struct.pack_into(">H", r, 26, 1)  # num_image_pages
    enc_key = DES.new(erdr2pml.fixKey(user_key), DES.MODE_ECB).encrypt(content_key)
    enc_sha = hashlib.sha1(content_key).digest()
    if version == 260:
        r[44:52] = enc_key
        r[52:72] = enc_sha
    else:
        r[172:180] = enc_key
        r[56:76] = enc_sha
    shuf = 7
    cookie_size = len(r) + 8
    cookie_plain = _shuffle(r, shuf) + struct.pack(">LL", shuf, cookie_size)
    cookie_enc = DES.new(erdr2pml.fixKey(cookie_key), DES.MODE_ECB).encrypt(cookie_plain)
    sec0 = struct.pack(">H", version) + b"\x00" * 10
    sec1 = enc_page + cookie_enc
    img_hdr = bytearray(62)
    img_hdr[4:12] = b"pic1.png"
    sec2 = bytes(img_hdr) + b"\x89PNG\r\n\x1a\nFAKEPNG"
    sections = [sec0, sec1, sec2]
    header = bytearray(78 + len(sections) * 8)
    header[0:10] = b"TestReader"
    header[60:68] = b"PNRdPPrs"
    struct.pack_into(">H", header, 76, len(sections))
    off = len(header)
    for i, s in enumerate(sections):
        struct.pack_into(">LBBBB", header, 78 + i * 8, off, 0, 0, 0, i)
        off += len(s)
    dest.write_bytes(bytes(header) + b"".join(sections))


# Minimal Binary Ion 1.0 encoder for synthetic KFX-ZIP fixtures.
_ION_SYM = {name: 10 + i for i, name in enumerate(ref_ion.SYM_NAMES)}


def _ion_varuint(val):
    parts = []
    while True:
        parts.append(val & 0x7F)
        val >>= 7
        if not val:
            break
    parts.reverse()
    parts[-1] |= 0x80
    return bytes(parts)


def _ion_typed(tid, body):
    if len(body) < 14:
        return bytes([(tid << 4) | len(body)]) + body
    return bytes([(tid << 4) | 14]) + _ion_varuint(len(body)) + body


def _ion_uint(val):
    if val == 0:
        return _ion_typed(2, b"")
    n = (val.bit_length() + 7) // 8
    return _ion_typed(2, val.to_bytes(n, "big"))


def _ion_sym(sid):
    n = (sid.bit_length() + 7) // 8
    return _ion_typed(7, sid.to_bytes(n, "big"))


def _ion_str(s):
    return _ion_typed(8, s.encode("utf-8"))


def _ion_blob(b):
    return _ion_typed(10, b)


def _ion_list(items):
    return _ion_typed(11, b"".join(items))


def _ion_struct(fields):
    body = b"".join(_ion_varuint(fid) + val for fid, val in fields)
    return _ion_typed(13, body)


def _ion_annot(sids, val):
    ann = b"".join(_ion_varuint(s) for s in sids)
    body = _ion_varuint(len(ann)) + ann + val
    return _ion_typed(14, body)


def _ion_symtab():
    imp = _ion_struct(
        [
            (4, _ion_str("ProtectedData")),
            (5, _ion_uint(1)),
            (8, _ion_uint(len(ref_ion.SYM_NAMES))),
        ]
    )
    return b"\xe0\x01\x00\xea" + _ion_annot([3], _ion_struct([(6, _ion_list([imp]))]))


def _build_kfx_zip(dest, pid_dsn, pid_secret, compressed):
    book_key = bytes(range(32, 48))
    page_iv = bytes(range(16, 32))
    voucher_iv = bytes(range(1, 17))
    secret_key_struct = _ion_annot(
        [_ION_SYM["com.amazon.drm.SecretKey@1.0"]],
        _ion_struct(
            [
                (_ION_SYM["algorithm"], _ion_str("AES")),
                (_ION_SYM["format"], _ion_str("RAW")),
                (_ION_SYM["encoded"], _ion_blob(book_key)),
            ]
        ),
    )
    keyset_ion = _ion_symtab() + _ion_annot(
        [_ION_SYM["com.amazon.drm.KeySet@1.0"]], _ion_list([secret_key_struct])
    )
    shared = (
        b"PIDv3AESCBCSHA256"
        + b"ACCOUNT_SECRET"
        + pid_secret.encode("ascii")
        + b"CLIENT_ID"
        + pid_dsn.encode("ascii")
    )
    obf = bytes(ref_ion.obfuscate(shared, 2))
    vkey = hmac.new(obf, b"PIDv3", hashlib.sha256).digest()
    voucher_ct = AES.new(vkey[:32], AES.MODE_CBC, voucher_iv).encrypt(
        pad(keyset_ion, 16)
    )
    license_struct = _ion_annot(
        [_ION_SYM["com.amazon.drm.License@1.0"]],
        _ion_struct([(_ION_SYM["license_type"], _ion_str("Purchase"))]),
    )
    inner_voucher = _ion_symtab() + _ion_annot(
        [_ION_SYM["com.amazon.drm.Voucher@1.0"]],
        _ion_struct(
            [
                (_ION_SYM["cipher_iv"], _ion_blob(voucher_iv)),
                (_ION_SYM["cipher_text"], _ion_blob(voucher_ct)),
                (_ION_SYM["license"], license_struct),
            ]
        ),
    )
    strategy = _ion_annot(
        [_ION_SYM["com.amazon.drm.PIDv3@1.0"]],
        _ion_struct(
            [
                (_ION_SYM["encryption_algorithm"], _ion_str("AES")),
                (_ION_SYM["encryption_transformation"], _ion_str("CBC")),
                (_ION_SYM["hashing_algorithm"], _ion_str("SHA256")),
                (
                    _ION_SYM["lock_parameters"],
                    _ion_list([_ion_str("CLIENT_ID"), _ion_str("ACCOUNT_SECRET")]),
                ),
            ]
        ),
    )
    voucher_file = _ion_symtab() + _ion_annot(
        [_ION_SYM["com.amazon.drm.VoucherEnvelope@2.0"]],
        _ion_struct(
            [
                (_ION_SYM["voucher"], _ion_blob(inner_voucher)),
                (_ION_SYM["strategy"], strategy),
            ]
        ),
    )
    page_body = PAYLOAD
    if compressed:
        comp = lzma.compress(page_body, format=lzma.FORMAT_ALONE)
        page_msg = b"\x00" + comp
        ct_val = _ion_annot(
            [_ION_SYM["com.amazon.drm.Compressed@1.0"]],
            _ion_blob(AES.new(book_key, AES.MODE_CBC, page_iv).encrypt(pad(page_msg, 16))),
        )
    else:
        ct_val = _ion_blob(
            AES.new(book_key, AES.MODE_CBC, page_iv).encrypt(pad(page_body, 16))
        )
    env_meta = _ion_annot(
        [_ION_SYM["com.amazon.drm.EnvelopeMetadata@1.0"]],
        _ion_struct([(_ION_SYM["encryption_voucher"], _ion_str("v1"))]),
    )
    enc_page = _ion_annot(
        [_ION_SYM["com.amazon.drm.EncryptedPage@1.0"]],
        _ion_struct(
            [
                (_ION_SYM["cipher_iv"], _ion_blob(page_iv)),
                (_ION_SYM["cipher_text"], ct_val),
            ]
        ),
    )
    drmion_body = (
        _ion_symtab()
        + _ion_annot([_ION_SYM["doctype"]], _ion_sym(_ION_SYM["com.amazon.drm.Envelope@1.0"]))
        + _ion_annot(
            [_ION_SYM["com.amazon.drm.Envelope@1.0"]], _ion_list([env_meta, enc_page])
        )
        + _ion_annot([_ION_SYM["enddoc"]], _ion_sym(_ION_SYM["com.amazon.drm.Envelope@1.0"]))
    )
    drmion_file = b"\xeaDRMION\xee" + drmion_body + b"\xe0DRMION\xee"
    archive(dest, {"voucher.kfx": voucher_file, "book.kfx": drmion_file, "meta.txt": b"keep"})


def bookcase(kind, wd):
    key = bytes(range(16))
    bookkey = bytes(range(24, 40))
    inp, keyfile = wd / "input.epub", wd / "license"
    if kind in ("pdf-rc4", "pdf-aes128", "pdf-aes256", "wrong-pdf"):
        from pypdf import PdfWriter

        dest = wd / "edition.pdf"
        doc = PdfWriter()
        doc.add_blank_page(width=210, height=297)
        doc.add_metadata({"/Title": "Test edition", "/Author": "Test Author"})
        doc.encrypt(
            "test password",
            permissions_flag=4,
            algorithm={"pdf-rc4": "RC4-128", "pdf-aes256": "AES-256"}.get(kind, "AES-128"),
        )
        doc.write(dest)
        keyfile.write_text("other password" if kind == "wrong-pdf" else "test password")
        return dest, keyfile
    if kind in ("pdf-adept", "pdf-adept-hardened", "pdf-nook", "wrong-pdf-adept"):
        dest = wd / "edition.pdf"
        more = ""
        typ = "0"
        if kind == "pdf-nook":
            keyfile.write_bytes(base64.b64encode(key))
            rights_key = AES.new(key, AES.MODE_CBC, iv=bytes(16)).encrypt(
                pad(b"x" * 16 + bookkey, 16)
            )
        else:
            rsa = RSA.generate(1024)
            rights_key = PKCS1_v1_5.new(rsa.public_key()).encrypt(bookkey)
            keyfile.write_bytes(
                rsa.export_key(format="DER")
                if kind != "wrong-pdf-adept"
                else RSA.generate(1024).export_key(format="DER")
            )
            if kind == "pdf-adept-hardened":
                typ = "11"
                ids = [uuid.UUID(int=i) for i in [1, 2, 7]]
                iv = uuid.UUID(int=1 ^ 2 ^ 7).bytes
                r = int(typ) % 16
                h = hashlib.sha256(typ.encode()).digest()
                rights_key = AES.new(
                    h[2 * r : 16 + r] + h[r : 2 * r], AES.MODE_CBC, iv
                ).encrypt(pad(rights_key, 16))
                more = "".join(
                    f"<{tag}>{u}</{tag}>"
                    for tag, u in zip(["resource", "device", "fulfillment"], ids)
                )
        rights_xml = f'<rights xmlns="http://ns.adobe.com/adept">{more}<encryptedKey keyType="{typ}">{base64.b64encode(rights_key).decode()}</encryptedKey></rights>'.encode()
        _build_ebx_pdf(dest, rights_xml, bookkey)
        return dest, keyfile
    if kind in ("ereader-v272", "ereader-v260", "wrong-ereader"):
        dest = wd / "edition.pdb"
        user_key = erdr2pml.getuser_key("Test Reader", "12345678")
        _build_ereader_pdb(dest, 260 if kind == "ereader-v260" else 272, user_key)
        keyfile.write_text(
            "Other Reader:87654321" if kind == "wrong-ereader" else "Test Reader:12345678"
        )
        return dest, keyfile
    if kind in ("kfx-plain", "kfx-lzma", "wrong-kfx"):
        dest = wd / "edition.kfx-zip"
        dsn = "A1B2C3D4E5F60708"
        secret = "0123456789abcdef0123456789abcdef01234567"
        _build_kfx_zip(dest, dsn, secret, compressed=(kind == "kfx-lzma"))
        keyfile.write_text(
            "0000000000000000" + ("f" * 40) if kind == "wrong-kfx" else dsn + secret
        )
        return dest, keyfile
    if kind.startswith("kobo") or kind == "wrong-kobo":
        kdir = wd / "Kobo"
        (kdir / "kepub").mkdir(parents=True)
        db = sqlite3.connect(kdir / "Kobo.sqlite")
        db.executescript(
            "CREATE TABLE content(ContentID,Title,Attribution,Series); CREATE TABLE content_keys(volumeid,elementid,elementkey);"
        )
        db.executemany(
            "INSERT INTO content VALUES (?,?,?,?)",
            [
                ("A", "Test edition", "Test Author", ""),
                ("B", "Another book", "Another Author", ""),
            ],
        )
        db.execute(
            "INSERT INTO content_keys VALUES(?,?,?)",
            (
                "A",
                "chapter.xhtml",
                base64.b64encode(AES.new(key, AES.MODE_ECB).encrypt(bookkey)).decode(),
            ),
        )
        db.commit()
        db.close()
        archive(
            kdir / "kepub/A",
            dict(
                MEMBERS,
                **{
                    "chapter.xhtml": AES.new(bookkey, AES.MODE_ECB).encrypt(
                        pad(PAYLOAD, 16)
                    )
                },
            ),
        )
        archive(kdir / "kepub/B", MEMBERS)
        keyfile.write_bytes(key if kind != "wrong-kobo" else bytes(16))
        return kdir, keyfile
    if kind in ("mobi", "kf8", "wrong-pid"):
        keyfile.write_text("BOOK1234" if kind != "wrong-pid" else "DIFF1234")
        pid = b"BOOK1234".ljust(16, b"\0")
        wrapper = mobidedrm.PC1(
            bytes.fromhex("723833b0b4f2e3cadf0901d6e2e03f96"), pid, False
        )
        cookie = mobidedrm.PC1(
            wrapper, struct.pack(">II16sII", 42, 1, bookkey, 0, 0), False
        )
        header = bytearray(360)
        struct.pack_into(">H", header, 0, 1)
        struct.pack_into(">HHH", header, 8, 1, 4096, 2)
        header[16:20] = b"MOBI"
        struct.pack_into(">I", header, 20, 228)
        struct.pack_into(">I", header, 28, 65001)
        struct.pack_into(">I", header, 104, 8 if kind == "kf8" else 6)
        struct.pack_into(">IIII", header, 168, 290, 1, 48, 0)
        header[290:338] = struct.pack(
            ">IIIB3x32s", 42, 48, 1, sum(wrapper) % 256, cookie
        )
        pdb = bytearray(96)
        pdb[60:68] = b"BOOKMOBI"
        struct.pack_into(">H", pdb, 76, 2)
        struct.pack_into(">I", pdb, 78, len(pdb))
        struct.pack_into(">I", pdb, 86, len(pdb) + len(header))
        inp = wd / ("input.azw3" if kind == "kf8" else "input.mobi")
        inp.write_bytes(pdb + header + mobidedrm.PC1(bookkey, PAYLOAD, False))
        return inp, keyfile
    rsa = RSA.generate(1024)
    rights_key = PKCS1_v1_5.new(rsa.public_key()).encrypt(bookkey)
    keyfile.write_bytes(
        rsa.export_key(format="DER")
        if kind != "wrong-adobe"
        else RSA.generate(1024).export_key(format="DER")
    )
    if kind == "passhash":
        keyfile.write_bytes(base64.b64encode(key))
        rights_key = AES.new(key, AES.MODE_CBC, iv=bytes(16)).encrypt(
            pad(b"x" * 16 + bookkey, 16)
        )
    more = ""
    typ = "0"
    if kind == "hardened":
        typ = "11"
        ids = [uuid.UUID(int=i) for i in [1, 2, 7]]
        iv = uuid.UUID(int=1 ^ 2 ^ 7).bytes
        r = int(typ) % 16
        h = hashlib.sha256(typ.encode()).digest()
        rights_key = AES.new(
            h[2 * r : 16 + r] + h[r : 2 * r], AES.MODE_CBC, iv
        ).encrypt(pad(rights_key, 16))
        more = "".join(
            f"<{tag}>{u}</{tag}>"
            for tag, u in zip(["resource", "device", "fulfillment"], ids)
        )
    m = dict(MEMBERS)
    m["META-INF/rights.xml"] = (
        f'<rights xmlns="http://ns.adobe.com/adept">{more}<encryptedKey keyType="{typ}">{base64.b64encode(rights_key).decode()}</encryptedKey></rights>'.encode()
    )
    methods = [
        "http://www.w3.org/2001/04/xmlenc#aes128-cbc",
        "http://ns.adobe.com/adept/xmlenc#aes128-cbc-uncompressed",
        "http://www.idpf.org/2008/embedding",
    ]
    names = ["chapter.xhtml", "assets/image.bin", "assets/font.otf"]
    m["META-INF/encryption.xml"] = (
        '<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:e="http://www.w3.org/2001/04/xmlenc#">'
        + "".join(
            f'<e:EncryptedData><e:EncryptionMethod Algorithm="{a}"/><e:CipherData><e:CipherReference URI="{n}"/></e:CipherData></e:EncryptedData>'
            for n, a in zip(names, methods)
        )
        + "</encryption>"
    ).encode()
    for i, n in enumerate(names[:2]):
        data = m[n]
        raw = zlib.compress(data)[2:-4] if i == 0 else data
        m[n] = AES.new(bookkey, AES.MODE_CBC, iv=bytes(16)).encrypt(
            bytes(16) + pad(raw, 16)
        )
    archive(inp, m)
    return inp, keyfile


def _native_cmd():
    if "CALIBRE_IMPORT_FIXTURE" in os.environ:
        return [os.environ["CALIBRE_IMPORT_FIXTURE"]]
    return [os.environ["CALIBRE_IMPORT_CLI"], "calibre-import"]


def run_case(mode, kind, wd):
    src, key = bookcase(kind, wd)
    is_pdf = kind.startswith("pdf-") or kind in ("wrong-pdf", "wrong-pdf-adept")
    is_ereader = kind.startswith("ereader-") or kind == "wrong-ereader"
    is_kfx = kind.startswith("kfx-") or kind == "wrong-kfx"
    is_kobo = kind.startswith("kobo") or kind == "wrong-kobo"
    is_mobi = kind in ("mobi", "kf8", "wrong-pid")
    is_list = kind == "kobo-list"
    ext = ".pdf" if is_pdf else ".pmlz" if is_ereader else ".kfx-zip" if is_kfx else ".epub"
    output = wd / ("result" + ext)
    book_id = "B" if kind == "kobo-clear" else "A"
    if mode == "native":
        args = (
            ["kobo-list", src]
            if is_list
            else ["kobo-export", src, book_id, output]
            if is_kobo
            else ["export", src, output]
        )
        r = subprocess.run([*_native_cmd(), *args, "--key-file", key], capture_output=True)
        if is_list:
            assert r.returncode == 0, r.stderr
            return [
                [b["id"], b["title"], b["author"], b["series"], b["protected"]]
                for b in json.loads(r.stdout)
            ]
        if r.returncode:
            if not kind.startswith("wrong-"):
                raise RuntimeError(r.stderr.decode())
            assert not output.exists()
            return "rejected"
    elif is_pdf:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            try:
                if kind == "pdf-nook":
                    rc = ineptpdf.decryptBook(
                        key.read_text().strip(), str(src), str(output), inept=False
                    )
                else:
                    rc = ineptpdf.decryptBook(
                        bytearray(key.read_bytes()), str(src), str(output), inept=True
                    )
                if rc != 0:
                    if not kind.startswith("wrong-"):
                        raise RuntimeError(rc)
                    return "rejected"
            except (ineptpdf.ADEPTInvalidPasswordError, ineptpdf.ADEPTError):
                if not kind.startswith("wrong-"):
                    raise
                return "rejected"
    elif is_ereader:
        name, cc = key.read_text().strip().split(":", 1)
        ukey = erdr2pml.getuser_key(name, cc)
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            rc = erdr2pml.decryptBook(str(src), str(output), True, ukey)
        if rc != 0:
            if not kind.startswith("wrong-"):
                raise RuntimeError(rc)
            return "rejected"
    elif is_kfx:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            book = kfxdedrm.KFXZipBook(str(src))
            try:
                book.processBook([key.read_text().strip()])
                book.getFile(str(output))
            except Exception:
                if not kind.startswith("wrong-"):
                    raise
                return "rejected"
    elif is_kobo:
        with contextlib.redirect_stdout(io.StringIO()):
            lib = obok.KoboLibrary(desktopkobodir=str(src))
            try:
                if is_list:
                    return [
                        [b.volumeid, b.title, b.author, b.series, b.has_drm]
                        for b in lib.books
                    ]
                book = next(b for b in lib.books if b.volumeid == book_id)
                res = obok.decrypt_book(
                    book, types.SimpleNamespace(userkeys=[key.read_bytes()])
                )
                if res:
                    return "rejected"
                Path(book.title + ".epub").rename(output)
            finally:
                lib.close()
    elif is_mobi:
        with contextlib.redirect_stdout(io.StringIO()):
            try:
                output.write_bytes(
                    mobidedrm.getUnencryptedBook(str(src), [key.read_text()])
                )
            except mobidedrm.DrmException:
                if not kind.startswith("wrong-"):
                    raise
                return "rejected"
    else:
        with contextlib.redirect_stdout(io.StringIO()):
            res = ineptepub.decryptBook(key.read_bytes(), str(src), str(output))
        if res:
            if not kind.startswith("wrong-"):
                raise RuntimeError(res)
            return "rejected"
    if kind.startswith("wrong-"):
        raise AssertionError("incorrect key accepted")
    if is_pdf:
        from pypdf import PdfReader

        doc = PdfReader(output)
        assert not doc.is_encrypted
        return [
            len(doc.pages),
            [float(x) for x in doc.pages[0].mediabox],
            doc.metadata.title,
            doc.metadata.author,
        ]
    if is_ereader:
        results = fingerprint(output)
        assert "edition.pml" in results and "images/pic1.png" in results
        return results
    if is_kfx:
        results = fingerprint(output)
        assert results["book.kfx"] == hashlib.sha256(PAYLOAD).hexdigest()
        return results
    if is_mobi:
        return hashlib.sha256(output.read_bytes()).hexdigest()
    results = fingerprint(output)
    assert results["chapter.xhtml"] == hashlib.sha256(PAYLOAD).hexdigest()
    return results


if __name__ == "__main__":
    if sys.argv[1] == "inputs":
        for c in CASES:
            print(json.dumps({"name": c, "args": [c]}))
    else:
        with tempfile.TemporaryDirectory() as tmp:
            os.chdir(tmp)
            print(json.dumps(run_case(sys.argv[1], sys.argv[2], Path(tmp)), sort_keys=True))
