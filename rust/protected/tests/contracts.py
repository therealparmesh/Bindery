"""Compare portable book imports on synthetic, locally generated editions and keys."""
import base64
import contextlib
import hashlib
import importlib
import io
import json
import os
import sqlite3
import struct
import subprocess
import sys
import tempfile
import types
import zipfile
import zlib
from pathlib import Path
from xml.etree import ElementTree as ET

from Crypto.Cipher import AES, PKCS1_v1_5
from Crypto.PublicKey import RSA
from Crypto.Util.Padding import pad

REF = Path(os.environ["DEDRM_REFERENCE"])
sys.path.insert(0, str(REF / "DeDRM_plugin"))
package = types.ModuleType("reference_dedrm")
package.__path__ = [str(REF / "DeDRM_plugin")]
sys.modules[package.__name__] = package
from reference_dedrm import mobidedrm
from reference_dedrm import ineptepub, ineptpdf
sys.path.insert(0, str(REF / "Obok_plugin"))
from obok import obok

CASES = ["adobe", "hardened", "passhash", "wrong-adobe", "kobo", "kobo-clear", "kobo-list", "wrong-kobo", "mobi", "kf8", "wrong-pid", "pdf-rc4", "pdf-aes128", "pdf-aes256", "wrong-pdf"]
PAYLOAD = b'<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p>A purchased test edition.</p></body></html>'
MEMBERS = {"mimetype": b"application/epub+zip",
           "META-INF/container.xml": b'<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
           "book.opf": b'<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="i"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="i">demo1</dc:identifier><dc:title>Test edition</dc:title><dc:creator>Test Author</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="ch" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>',
           "chapter.xhtml": PAYLOAD, "assets/image.bin": b"second resource", "assets/font.otf": b"unchanged font"}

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
                values[n] = sorted(e.attrib.get("URI","") for e in ET.fromstring(raw).iter() if "URI" in e.attrib)
            else:
                values[n] = hashlib.sha256(raw).hexdigest()
        return values

def bookcase(kind,wd):
    key = bytes(range(16)); bookkey = bytes(range(24,40))
    inp, keyfile = wd / "input.epub", wd / "license"
    if kind.startswith("pdf-") or kind=="wrong-pdf":
        from pypdf import PdfWriter
        dest=wd/"edition.pdf"
        doc=PdfWriter()
        doc.add_blank_page(width=210,height=297)
        doc.add_metadata({"/Title":"Test edition","/Author":"Test Author"})
        doc.encrypt("test password",permissions_flag=4,algorithm={"pdf-rc4":"RC4-128","pdf-aes256":"AES-256"}.get(kind,"AES-128"))
        doc.write(dest)
        keyfile.write_text("other password" if kind=="wrong-pdf" else "test password")
        return dest,keyfile
    if kind.startswith("kobo") or kind=="wrong-kobo":
        kdir=wd/"Kobo"; (kdir/"kepub").mkdir(parents=True)
        db=sqlite3.connect(kdir/"Kobo.sqlite")
        db.executescript("CREATE TABLE content(ContentID,Title,Attribution,Series); CREATE TABLE content_keys(volumeid,elementid,elementkey);")
        db.executemany("INSERT INTO content VALUES (?,?,?,?)", [("A","Test edition","Test Author",""),("B","Another book","Another Author","")])
        db.execute("INSERT INTO content_keys VALUES(?,?,?)",("A","chapter.xhtml",base64.b64encode(AES.new(key,AES.MODE_ECB).encrypt(bookkey)).decode()))
        db.commit(); db.close()
        archive(kdir/"kepub/A",dict(MEMBERS,**{"chapter.xhtml":AES.new(bookkey,AES.MODE_ECB).encrypt(pad(PAYLOAD,16))}))
        archive(kdir/"kepub/B",MEMBERS); keyfile.write_bytes(key if kind!="wrong-kobo" else bytes(16))
        return kdir,keyfile
    if kind in ("mobi","kf8","wrong-pid"):
        keyfile.write_text("BOOK1234" if kind!="wrong-pid" else "DIFF1234")
        pid=b"BOOK1234".ljust(16,b"\0")
        wrapper=mobidedrm.PC1(bytes.fromhex("723833b0b4f2e3cadf0901d6e2e03f96"),pid,False)
        cookie=mobidedrm.PC1(wrapper,struct.pack(">II16sII",42,1,bookkey,0,0),False)
        header=bytearray(360);struct.pack_into(">H",header,0,1);struct.pack_into(">HHH",header,8,1,4096,2)
        header[16:20]=b"MOBI";struct.pack_into(">I",header,20,228);struct.pack_into(">I",header,28,65001);struct.pack_into(">I",header,104,8 if kind=="kf8" else 6)
        struct.pack_into(">IIII",header,168,290,1,48,0);header[290:338]=struct.pack(">IIIB3x32s",42,48,1,sum(wrapper)%256,cookie)
        pdb=bytearray(96);pdb[60:68]=b"BOOKMOBI";struct.pack_into(">H",pdb,76,2);struct.pack_into(">I",pdb,78,len(pdb));struct.pack_into(">I",pdb,86,len(pdb)+len(header))
        inp=wd/("input.azw3" if kind=="kf8" else "input.mobi")
        inp.write_bytes(pdb+header+mobidedrm.PC1(bookkey,PAYLOAD,False));return inp,keyfile
    rsa=RSA.generate(1024);rights_key=PKCS1_v1_5.new(rsa.public_key()).encrypt(bookkey)
    keyfile.write_bytes(rsa.export_key(format="DER") if kind!="wrong-adobe" else RSA.generate(1024).export_key(format="DER"))
    if kind=="passhash":
        keyfile.write_bytes(base64.b64encode(key))
        rights_key=AES.new(key,AES.MODE_CBC,iv=bytes(16)).encrypt(pad(b"x"*16+bookkey,16))
    more=""
    typ="0"
    if kind=="hardened":
        import uuid
        typ="11";ids=[uuid.UUID(int=i) for i in [1,2,7]]
        iv=uuid.UUID(int=1^2^7).bytes;r=int(typ)%16;h=hashlib.sha256(typ.encode()).digest()
        rights_key=AES.new(h[2*r:16+r]+h[r:2*r],AES.MODE_CBC,iv).encrypt(pad(rights_key,16))
        more="".join(f"<{tag}>{u}</{tag}>" for tag,u in zip(["resource","device","fulfillment"],ids))
    m=dict(MEMBERS)
    m["META-INF/rights.xml"]=f'<rights xmlns="http://ns.adobe.com/adept">{more}<encryptedKey keyType="{typ}">{base64.b64encode(rights_key).decode()}</encryptedKey></rights>'.encode()
    methods=["http://www.w3.org/2001/04/xmlenc#aes128-cbc","http://ns.adobe.com/adept/xmlenc#aes128-cbc-uncompressed","http://www.idpf.org/2008/embedding"]
    names=["chapter.xhtml","assets/image.bin","assets/font.otf"]
    m["META-INF/encryption.xml"]=('<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:e="http://www.w3.org/2001/04/xmlenc#">'+''.join(f'<e:EncryptedData><e:EncryptionMethod Algorithm="{a}"/><e:CipherData><e:CipherReference URI="{n}"/></e:CipherData></e:EncryptedData>' for n,a in zip(names,methods))+'</encryption>').encode()
    for i,n in enumerate(names[:2]):
        data=m[n]; raw=zlib.compress(data)[2:-4] if i==0 else data
        m[n]=AES.new(bookkey,AES.MODE_CBC,iv=bytes(16)).encrypt(bytes(16)+pad(raw,16))
    archive(inp,m);return inp,keyfile

def run_case(mode,kind,wd):
    src,key=bookcase(kind,wd); output=wd/"result.epub"
    cli=os.environ["CALIBRE_IMPORT_CLI"]
    is_kobo=kind.startswith("kobo") or kind=="wrong-kobo"
    is_mobi=kind in ("mobi","kf8","wrong-pid")
    is_list=kind=="kobo-list"
    id="B" if kind=="kobo-clear" else "A"
    if mode=="native":
        args=["kobo-list",src] if is_list else ["kobo-export",src,id,output] if is_kobo else ["export",src,output]
        r=subprocess.run([cli,"calibre-import",*args,"--key-file",key],capture_output=True)
        if is_list:
            assert r.returncode==0,r.stderr
            return [[b["id"],b["title"],b["author"],b["series"],b["protected"]] for b in json.loads(r.stdout)]
        if r.returncode:
            if not kind.startswith("wrong-"):raise RuntimeError(r.stderr.decode())
            assert not output.exists();return "rejected"
    elif kind.startswith("pdf-") or kind=="wrong-pdf":
        with contextlib.redirect_stdout(io.StringIO()):
            try:
                assert ineptpdf.decryptBook(bytearray(key.read_bytes()),str(src),str(output))==0
            except ineptpdf.ADEPTInvalidPasswordError:
                if not kind.startswith("wrong-"):raise
                return "rejected"
    elif is_kobo:
        with contextlib.redirect_stdout(io.StringIO()):
            lib=obok.KoboLibrary(desktopkobodir=str(src))
            try:
                if is_list:return [[b.volumeid,b.title,b.author,b.series,b.has_drm] for b in lib.books]
                book=next(b for b in lib.books if b.volumeid==id)
                res=obok.decrypt_book(book,types.SimpleNamespace(userkeys=[key.read_bytes()]))
                if res: return "rejected"
                Path(book.title+".epub").rename(output)
            finally:lib.close()
    elif is_mobi:
        with contextlib.redirect_stdout(io.StringIO()):
            try: output.write_bytes(mobidedrm.getUnencryptedBook(str(src),[key.read_text()]))
            except mobidedrm.DrmException:
                if not kind.startswith("wrong-"):raise
                return "rejected"
    else:
        with contextlib.redirect_stdout(io.StringIO()):
            res=ineptepub.decryptBook(key.read_bytes(),str(src),str(output))
        if res:
            if not kind.startswith("wrong-"):raise RuntimeError(res)
            return "rejected"
    if kind.startswith("wrong-"):raise AssertionError("incorrect key accepted")
    if kind.startswith("pdf-"):
        from pypdf import PdfReader
        doc=PdfReader(output)
        assert not doc.is_encrypted
        return [len(doc.pages),[float(x) for x in doc.pages[0].mediabox],doc.metadata.title,doc.metadata.author]
    if is_mobi:return hashlib.sha256(output.read_bytes()).hexdigest()
    results=fingerprint(output)
    assert results["chapter.xhtml"]==hashlib.sha256(PAYLOAD).hexdigest()
    return results

if __name__=="__main__":
    if sys.argv[1]=="inputs":
        for c in CASES: print(json.dumps({"name":c,"args":[c]}))
    else:
        with tempfile.TemporaryDirectory() as tmp:
            os.chdir(tmp)
            print(json.dumps(run_case(sys.argv[1],sys.argv[2],Path(tmp)),sort_keys=True))
