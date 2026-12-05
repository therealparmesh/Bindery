"""Record stock calibre 9.20 RTF/ODT/PDB metadata and scrambled LRF decoding, then replay Rune."""

import json
import os
import shlex
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile

CASES = [
    'rtf-create',
    'rtf-update',
    'odt-existing',
    'odt-no-meta',
    'pdb-title',
    'lrf-scrambled',
]

FIELDS = dict(
    title='Coastal Édition',
    authors='Ada North & Rodrigo Silva Costa',
    publisher='Quay Press',
    tags='Harbour, Birds',
    comments='Shelf notes and field guide.',
    series='Field Atlas',
    series_index='2.5',
    pubdate='2012-03-04',
    languages='fra',
    identifiers='isbn:9780306406157, doi:10.1234/example',
    rating='8',
    author_sort='North, Ada & Costa, Rodrigo Silva',
    title_sort='Coastal Édition',
)


def make_odt(path: Path, with_meta: bool):
    manifest_extra = (
        '<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/>'
        if with_meta
        else ''
    )
    manifest = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
        '<manifest:file-entry manifest:full-path="/" manifest:version="1.3" manifest:media-type="application/vnd.oasis.opendocument.text"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        f'{manifest_extra}</manifest:manifest>'
    )
    content = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3">'
        '<office:body><office:text><text:p>Body text stays untouched.</text:p></office:text></office:body>'
        '</office:document-content>'
    )
    meta = (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"'
        ' xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0"'
        ' xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.3">'
        '<office:meta><dc:title>Old Title</dc:title>'
        '<meta:user-defined meta:name="custom.keep" meta:value-type="string">preserved</meta:user-defined>'
        '</office:meta></office:document-meta>'
    )
    with ZipFile(path, 'w') as zf:
        zf.writestr('mimetype', b'application/vnd.oasis.opendocument.text', compress_type=ZIP_STORED)
        zf.writestr('META-INF/manifest.xml', manifest.encode('utf-8'), compress_type=ZIP_DEFLATED)
        zf.writestr('content.xml', content.encode('utf-8'), compress_type=ZIP_DEFLATED)
        if with_meta:
            zf.writestr('meta.xml', meta.encode('utf-8'), compress_type=ZIP_DEFLATED)


def make_scrambled_lrf(path: Path, reference_html: Path, reference_bin: Path):
    """Build a valid LRF with stock ebook-convert, then scramble its text streams with xor_key=0x37."""
    raw_lrf = path.with_suffix('.plain.lrf')
    reference_html.write_text(
        '<html><head><title>Scrambled LRF</title></head>'
        '<body><h1>Chapter One</h1><p>First descrambled paragraph.</p>'
        '<p>Second descrambled paragraph.</p></body></html>',
        encoding='utf-8',
    )
    subprocess.run(
        [reference_bin / 'ebook-convert', reference_html, raw_lrf],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    data = bytearray(raw_lrf.read_bytes())
    xor_key = 0x37
    struct.pack_into('<H', data, 0x0A, xor_key)
    count = struct.unpack_from('<Q', data, 16)[0]
    table_off = struct.unpack_from('<Q', data, 24)[0]
    scrambled_count = 0
    for i in range(count):
        entry_off = table_off + i * 16
        _oid, offset, size, _res = struct.unpack_from('<IIII', data, entry_off)
        pos = offset
        end = offset + size
        if data[pos:pos + 2] != b'\x00\xf5':
            continue
        kind = struct.unpack_from('<H', data, pos + 6)[0]
        pos += 8
        stream_size = 0
        flags_pos = None
        while pos + 2 <= end:
            tag = data[pos]
            if data[pos + 1] != 0xF5:
                break
            pos += 2
            if tag == 0x01:
                break
            if tag == 0x04:
                stream_size = struct.unpack_from('<I', data, pos)[0]
                pos += 4
            elif tag == 0x54:
                flags_pos = pos
                pos += 2
            elif tag == 0x05:
                if flags_pos is not None and stream_size > 0:
                    flags = struct.unpack_from('<H', data, flags_pos)[0]
                    struct.pack_into('<H', data, flags_pos, flags | 0x200)
                    key = (stream_size % xor_key) + 0xF
                    limit = min(stream_size, 0x400) if kind in (0x11, 0x17, 0x19) else stream_size
                    for k in range(limit):
                        data[pos + k] ^= key
                    scrambled_count += 1
                pos += stream_size
            else:
                # Skip known fixed/variable tags in calibre-generated LRF objects
                if tag in (0x00, 0x29, 0xF9):
                    pos += 6
                elif tag in (0x06, 0x4D, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A,
                             0x6B, 0x6E, 0x71, 0x72, 0x81, 0x82, 0xA2, 0xA6, 0xA8, 0xA9, 0xAA,
                             0xAB, 0xAC, 0xAD, 0xAE, 0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
                             0xB8, 0xB9, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xC1, 0xC2, 0xC4, 0xC7,
                             0xC9, 0xD2, 0xD6):
                    pass
                elif tag in (0x02, 0x03, 0x07, 0x08, 0x09, 0x0A, 0x17, 0x18, 0x2D, 0x34, 0x37,
                             0x44, 0x45, 0x4B, 0x4C, 0x53, 0x5B, 0x7B, 0x7C, 0xA1, 0xA7, 0xD8,
                             0xF2, 0xF3, 0xF5, 0xF6, 0xF7, 0xF8):
                    pos += 4
                elif tag in (0x0D, 0x0E, 0x11, 0x12, 0x13, 0x14, 0x15, 0x19, 0x1A, 0x1B, 0x1C,
                             0x1D, 0x1E, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2A,
                             0x2B, 0x2C, 0x2E, 0x31, 0x32, 0x33, 0x35, 0x36, 0x38, 0x39, 0x3A,
                             0x3C, 0x3D, 0x3E, 0x41, 0x42, 0x46, 0x47, 0x48, 0x51, 0x52, 0x56,
                             0x57, 0x58, 0x5E, 0x61, 0x6D, 0x75, 0x76, 0x77, 0x79, 0x7A, 0xC3,
                             0xC5, 0xC6, 0xC8, 0xCA, 0xCC, 0xD4, 0xDA, 0xDB, 0xDC, 0xDD, 0xF1,
                             0xF4):
                    pos += 2
                elif tag in (0x49, 0x4A, 0x6C, 0xD9):
                    pos += 8
                elif tag in (0x4E, 0xD1):
                    pos += 12
                elif tag == 0x73:
                    pos += 10
                elif tag == 0xD7:
                    pos += 14
                elif tag in (0x0B, 0x5C):
                    n = struct.unpack_from('<H', data, pos)[0]
                    pos += 2 + 4 * n
                elif tag in (0x16, 0x55, 0x59, 0x5A, 0x5D):
                    n = struct.unpack_from('<H', data, pos)[0]
                    pos += 2 + n
                elif tag == 0x78:
                    n = struct.unpack_from('<H', data, pos + 6)[0]
                    pos += 10 + n
                else:
                    break
    assert scrambled_count > 0, 'Expected at least one scrambled LRF stream'
    path.write_bytes(bytes(data))


def run(engine: str, name: str):
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata.odt import get_metadata as get_odt, set_metadata as set_odt
    from calibre.ebooks.metadata.pdb import get_metadata as get_pdb, set_metadata as set_pdb
    from calibre.ebooks.metadata.rtf import get_metadata as get_rtf, set_metadata as set_rtf
    from calibre.utils.date import parse_date

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        bins = Path(os.environ['CALIBRE_BIN_DIR'])
        if name == 'lrf-scrambled':
            lrf = root / 'book.lrf'
            make_scrambled_lrf(lrf, root / 'src.html', bins)
            out = root / 'out.txt'
            if engine == 'stock':
                subprocess.run(
                    [bins / 'ebook-convert', lrf, out],
                    check=True,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            else:
                env = dict(
                    os.environ,
                    CALIBRE_FORMAT_CASE=name,
                    CALIBRE_FORMAT_INPUT=str(lrf),
                    CALIBRE_FORMAT_OUTPUT=str(out),
                )
                subprocess.run(
                    [os.environ['CALIBRE_EXTRA_FORMAT_TEST'], '--ignored', '--exact', 'rtf_odt_pdb_lrf_fixture'],
                    env=env,
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
            text = out.read_text(encoding='utf-8-sig')
            lines = [' '.join(line.split()) for line in text.splitlines() if line.strip()]
            assert any('First descrambled paragraph.' in l for l in lines), lines
            assert any('Second descrambled paragraph.' in l for l in lines), lines
            print(json.dumps({'has_first': True, 'has_second': True}, sort_keys=True))
            return

        if name.startswith('rtf-'):
            path = root / 'book.rtf'
            if name == 'rtf-create':
                path.write_bytes(rb'{\rtf1\ansi\ansicpg1252 Hello world.}')
            else:
                path.write_bytes(rb'{\rtf1\ansi\ansicpg1252{\info{\title Old}{\author Someone}} Hello world.}')
        elif name.startswith('odt-'):
            path = root / 'book.odt'
            make_odt(path, with_meta=(name == 'odt-existing'))
        elif name == 'pdb-title':
            path = root / 'book.pdb'
            # Minimal valid PalmDOC PDB header (78 bytes)
            header = bytearray(78)
            header[0:8] = b'OldTitle'
            header[60:68] = b'TEXtREAd'
            path.write_bytes(bytes(header))
        else:
            raise ValueError(name)

        if engine == 'stock':
            mi = Metadata(FIELDS['title'], [a.strip() for a in FIELDS['authors'].split('&')])
            mi.publisher = FIELDS['publisher']
            mi.tags = [t.strip() for t in FIELDS['tags'].split(',')]
            mi.comments = FIELDS['comments']
            mi.series = FIELDS['series']
            mi.series_index = float(FIELDS['series_index'])
            mi.pubdate = parse_date(FIELDS['pubdate'])
            mi.languages = [FIELDS['languages']]
            mi.identifiers = dict(p.split(':', 1) for p in [x.strip() for x in FIELDS['identifiers'].split(',')])
            mi.rating = float(FIELDS['rating'])
            mi.author_sort = FIELDS['author_sort']
            mi.title_sort = FIELDS['title_sort']
            with open(path, 'r+b') as fh:
                if name.startswith('rtf-'):
                    set_rtf(fh, mi)
                elif name.startswith('odt-'):
                    set_odt(fh, mi)
                elif name == 'pdb-title':
                    set_pdb(fh, mi)
        else:
            env = dict(
                os.environ,
                CALIBRE_FORMAT_CASE=name,
                CALIBRE_FORMAT_INPUT=str(path),
                CALIBRE_FORMAT_FIELDS=json.dumps(FIELDS),
                CALIBRE_FORMAT_NATIVE_JSON=str(root / 'native.json'),
            )
            subprocess.run(
                [os.environ['CALIBRE_EXTRA_FORMAT_TEST'], '--ignored', '--exact', 'rtf_odt_pdb_lrf_fixture'],
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
            )

        with open(path, 'rb') as fh:
            if name.startswith('rtf-'):
                m = get_rtf(fh)
                obs = dict(
                    title=m.title,
                    authors=m.authors,
                    publisher=m.publisher,
                    tags=m.tags,
                    comments=m.comments,
                )
            elif name.startswith('odt-'):
                m = get_odt(fh, extract_cover=False)
                obs = dict(
                    title=m.title,
                    authors=m.authors,
                    publisher=m.publisher,
                    tags=m.tags,
                    comments=m.comments,
                    languages=m.languages,
                    series=m.series,
                    series_index=m.series_index,
                    pubdate=m.pubdate.strftime('%Y-%m-%d') if m.pubdate else None,
                    identifiers=m.identifiers,
                    rating=m.rating,
                    title_sort=m.title_sort,
                    author_sort=m.author_sort,
                )
            elif name == 'pdb-title':
                m = get_pdb(fh, extract_cover=False)
                obs = dict(title=m.title)

        if engine != 'stock' and name != 'pdb-title':
            native = json.loads((root / 'native.json').read_text())
            for k in obs:
                assert native[k] == obs[k], (name, k, native[k], obs[k])
        print(json.dumps(obs, sort_keys=True, ensure_ascii=False))


if __name__ in ('__main__', 'site'):
    if len(sys.argv) > 1:
        run(*sys.argv[1:])
    else:
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp)
            inputs = p / 'inputs.jsonl'
            inputs.write_text(''.join(json.dumps({'name': n, 'args': [n]}) + '\n' for n in CASES))
            stock = Path(os.environ['CALIBRE_BIN_DIR']) / 'calibre-debug'
            runner = 'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            py = [str(stock), '-c', runner, '--', str(Path(__file__).resolve())]
            tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
            subprocess.run([tool, 'app', 'record', tmp, '--inputs', inputs, '--no-traps', '--timeout', '120', '--', *py, 'stock'], check=True)
            subprocess.run([tool, 'app', 'replay', tmp, '--build', shlex.join([*py, 'native']), '--timeout', '120'], check=True)
