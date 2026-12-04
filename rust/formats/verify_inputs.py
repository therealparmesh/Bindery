"""Compare native document/archive imports using an independent calibre installation."""
import argparse
import base64
import hashlib
import io
import os
from pathlib import Path, PurePosixPath
import struct
import subprocess
import tempfile
from xml.etree import ElementTree as ET
from zipfile import ZipFile
from urllib.parse import unquote
import zlib


def palm(path: Path, unicode: bool):
    enc = 'utf-16-le' if unicode else 'big5'
    delim = '\x1b'.encode(enc)
    chapters = ['出港', '返航']
    header = '航海日記'.encode(enc) + delim + b'2' + delim
    header += ('\r\n' if unicode else '\x1b').join(chapters).encode(enc)
    records = [header, '出港\r\n風自船首吹來。'.encode(enc), '﹁回來了﹂。'.encode(enc)]
    outer = bytearray(78)
    outer[60:68] = b'BOOKMTIU' if unicode else b'BOOKMTIT'
    outer[76:] = len(records).to_bytes(2, 'big')
    pos = 78 + len(records) * 8 + 2
    for i, data in enumerate(records):
        outer += struct.pack('>II', pos, i)
        pos += len(data)
    path.write_bytes(outer + b'\0\0' + b''.join(records))


def png(color: bytes) -> bytes:
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 64, 90, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress((b'\0' + 64 * color) * 90)) + chunk(b'IEND', b''))


def comic(path: Path) -> list:
    colors = [png(bytes([v, 127, 201])) for v in [17, 31, 69]]
    def pages(images):
        buf = io.BytesIO()
        with ZipFile(buf, 'w') as archive:
            for name, img in images:
                archive.writestr(name, img)
        return buf.getvalue()
    with ZipFile(path, 'w') as archive:
        archive.writestr('comics.txt', 'first.cbz:First Issue\nsecond.cbz:Second Issue'.encode('utf-16'))
        archive.writestr('second.cbz', pages([('p01.png', colors[2])]))
        archive.writestr('first.cbz', pages([('p10.png', colors[1]), ('p2.png', colors[0])]))
    return list(map(lambda b: hashlib.sha256(b).digest(), colors))


def comic_artwork(path: Path, originals: list) -> list:
    from posixpath import normpath
    with ZipFile(path) as z:
        package = ET.fromstring(z.read('META-INF/container.xml')).find('.//{*}rootfile').attrib['full-path']
        doc = ET.fromstring(z.read(package))
        manifest = {i.attrib['id']: i.attrib['href'] for i in doc.findall('.//{*}item')}
        pages = []
        for item in doc.findall('.//{*}itemref'):
            name = normpath(str(PurePosixPath(package).parent / unquote(manifest[item.attrib['idref']])))
            page = ET.fromstring(z.read(name))
            for elem in page.iter():
                if elem.tag.rsplit('}', 1)[-1] not in ('img', 'image'):
                    continue
                ref = elem.get('src') or elem.get('{http://www.w3.org/1999/xlink}href') or elem.get('href')
                if ref.startswith('data:') and ';base64,' in ref:
                    data = base64.b64decode(ref.partition(',')[2], validate=True)
                else:
                    data = z.read(normpath(str(PurePosixPath(name).parent / unquote(ref))))
                digest = hashlib.sha256(data).digest()
                if digest in originals and (not pages or pages[-1] != digest):
                    pages.append(digest)
        return pages


def stored_rar(files):
    archive = bytearray(b'Rar!\x1a\x07\0')
    def header(kind, flags, body):
        data = struct.pack('<BHH', kind, flags, 7+len(body)) + body
        return struct.pack('<H', zlib.crc32(data) & 0xffff) + data
    archive.extend(header(0x73, 0, bytes(6)))
    for name, data in files:
        name = name.encode()
        entry = struct.pack('<IIBIIBBHI', len(data), len(data), 3, zlib.crc32(data), 0, 20, 0x30, len(name), 0o100644)
        archive.extend(header(0x74, 0x8000, entry + name))
        archive.extend(data)
    archive.extend(header(0x7b, 0, b''))
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reference_bin', type=Path)
    parser.add_argument('native', type=Path)
    parser.add_argument('--putty-chm', type=Path, help='Optional original PuTTY CHM sample in the documented fixture corpus')
    args = parser.parse_args()
    stock = args.reference_bin.resolve() / ('ebook-convert.exe' if os.name == 'nt' else 'ebook-convert')
    native = args.native.resolve()
    with tempfile.TemporaryDirectory() as name:
        scratch = Path(name)
        env = dict(os.environ, CALIBRE_IGNORE_CUSTOM_PLUGINS='1', CALIBRE_CONFIG_DIRECTORY=str(scratch / 'config'))
        env.pop('CALIBRE_DEVELOP_FROM', None)
        def run(cmd):
            v = subprocess.run(cmd, env=env, cwd=scratch, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if v.returncode:
                raise RuntimeError(v.stdout.decode(errors='replace')[-1800:])
        for ext in ('pdb', 'updb'):
            source = scratch / ('haodoo.' + ext)
            palm(source, ext == 'updb')
            outputs = []
            for tool in (stock, native):
                path = scratch / (tool.name + '.txt')
                run([tool, source, path])
                outputs.append(' '.join(path.read_text(encoding='utf-8-sig').split()))
            assert outputs[0] == outputs[1] and '「回來了」。' in outputs[0], outputs
            print(f'PASS Haodoo {ext} text, chapter order and vertical punctuation', flush=True)
        source = scratch / 'collection.cbc'
        expected = comic(source)
        for tool in (stock, native):
            path = scratch / (tool.name + '.epub')
            run([tool, source, path, *(['--no-process'] if tool == stock else [])])
            assert comic_artwork(path, expected) == expected, f'Page order or artwork changed in {tool}'
        print('PASS CBC two-volume index order, numeric page names and original image payloads', flush=True)
        fixtures = Path(__file__).resolve().parent / 'tests/fixtures'
        with ZipFile(source) as z, ZipFile(io.BytesIO(z.read('first.cbz'))) as nested:
            rar_comic = scratch / 'book.cbr'
            rar_comic.write_bytes(stored_rar([(n, nested.read(n)) for n in nested.namelist()]))
        for source in (fixtures / 'image.cb7', rar_comic):
            for tool in (stock, native):
                dest = scratch / (tool.name + '.epub')
                run([tool, source, dest, *(['--no-process'] if tool == stock else [])])
                assert comic_artwork(dest, expected) == expected[:2], (tool, source)
            print(f'PASS {source.suffix} numeric page order and original image payloads', flush=True)
        epub = fixtures / 'harbour.epub'
        rar = scratch / 'book.rar'
        rar.write_bytes(stored_rar([('harbour.epub', epub.read_bytes())]))
        material = [rar]
        for ext in ('lrf', 'snb'):
            source = scratch / ('reference.'+ext)
            run([stock, epub, source])
            material.append(source)
        for source in material:
            outputs = []
            for tool in (stock, native):
                dest = scratch / (source.suffix[1:] + '-' + tool.name + '.txt')
                run([tool, source, dest])
                outputs.append(' '.join(dest.read_text(encoding='utf-8-sig').split()))
            assert outputs[0] == outputs[1] and 'La fenêtre donne sur la mer.' in outputs[0], (source, outputs)
            print(f'PASS imported {source.suffix} exact normalized book text from calibre', flush=True)
        if args.putty_chm:
            outputs = []
            for tool in (stock, native):
                dest = scratch / (tool.name + '-chm.txt')
                run([tool, args.putty_chm.resolve(), dest])
                outputs.append(dest.read_text(encoding='utf-8-sig'))
            excerpts = [s.strip()[:80] for s in outputs[0].splitlines() if len(s.strip()) >= 100]
            assert len(excerpts) > 1000
            content = ' '.join(outputs[1].split())
            position = 0
            for excerpt in excerpts:
                position = content.index(excerpt, position) + len(excerpt)
            print(f'PASS CHM {len(excerpts)} reference line excerpts in chapter order', flush=True)


if __name__ == '__main__':
    main()
