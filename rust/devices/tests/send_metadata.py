"""Compare the Rune device-send path with calibre 9.20's real DeviceManager and folder driver."""

import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
from zipfile import ZipFile


def records(path):
    raw = path.read_bytes()
    count = struct.unpack_from('>H', raw, 76)[0]
    offsets = [struct.unpack_from('>I', raw, 78 + i * 8)[0] for i in range(count)] + [len(raw)]
    return [raw[start:end] for start, end in zip(offsets, offsets[1:])]


def replace_record(path, index, payload):
    data = bytearray(path.read_bytes())
    slots = records(path)
    pos = struct.unpack_from('>I', data, 78 + 8 * index)[0]
    delta = len(payload) - len(slots[index])
    for i in range(index + 1, len(slots)):
        loc = 78 + i * 8
        struct.pack_into('>I', data, loc, struct.unpack_from('>I', data, loc)[0] + delta)
    data[pos : pos + len(slots[index])] = payload
    path.write_bytes(data)


def compare(root, executable, bins):
    from calibre.constants import numeric_version
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.folder_device.driver import FOLDER_DEVICE
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.ebooks.metadata.meta import get_metadata
    from calibre.gui2.device import DeviceManager
    from PIL import Image
    from io import BytesIO
    import json

    if not __debug__:
        raise RuntimeError("The comparison requires Python assertions")
    assert numeric_version == (9, 20, 0)
    source = root / 'source'
    source.mkdir()
    html = source / 'book.html'
    html.write_text(
        '<html><head><title>Original title</title></head><body><h1>Retained chapter</h1><p>Unchanged text.</p></body></html>'
    )
    for name, color in [('before', 'blue'), ('after', 'red')]:
        Image.new('RGB', (160, 240), color).save(root / (name + '.jpg'), 'JPEG')
    for ext in ('epub', 'kepub', 'mobi', 'azw3', 'htmlz', 'txtz', 'docx'):
        subprocess.run(
            [
                bins / 'ebook-convert',
                html,
                source / ('book.' + ext),
                '--cover',
                root / 'before.jpg',
                '--title',
                'Original title',
                '--authors',
                'Original author',
            ],
            stdout=subprocess.DEVNULL,
            check=True,
        )
    for ext in ('azw', 'prc', 'pobi', 'azw4'):
        shutil.copyfile(source / 'book.mobi', source / ('book.' + ext))
    # Print Replica content is a MOBI envelope around a section table and PDF.
    pdf_buffer = BytesIO()
    Image.new('RGB', (160, 240), 'white').save(pdf_buffer, 'PDF')
    pdf = pdf_buffer.getvalue()
    replica = b'%MOP' + struct.pack('>IIII', 1, 1, 20, len(pdf)) + pdf
    replace_record(source / 'book.azw4', 1, replica)
    shutil.copyfile(source / 'book.mobi', source / 'protected.mobi')
    r = bytearray(records(source / 'protected.mobi')[0])
    r[12:14] = b'\0\2'
    ptr = len(r)
    protection = bytes(range(48))
    r.extend(protection)
    struct.pack_into('>III', r, 0xA8, ptr, 1, 48)
    replace_record(source / 'protected.mobi', 0, r)
    shutil.copyfile(source / 'protected.mobi', source / 'no-exth.azw')
    r = bytearray(r)
    struct.pack_into('>I', r, 128, struct.unpack_from('>I', r, 128)[0] & ~0x40)
    replace_record(source / 'no-exth.azw', 0, r)
    (source / 'invalid.docx').write_bytes(b'Unsupported document. Send unchanged.')
    lib = root / 'library'
    db = LibraryDatabase(str(lib))
    api = db.new_api
    cases = [
        'book.' + ext
        for ext in (
            'epub',
            'kepub',
            'mobi',
            'azw3',
            'azw',
            'prc',
            'azw4',
            'docx',
            'htmlz',
            'txtz',
            'pobi',
        )
    ]
    cases += ['protected.mobi', 'no-exth.azw', 'invalid.docx', 'no-library-cover.azw3']
    shutil.copyfile(source / 'book.azw3', source / 'no-library-cover.azw3')
    owned = os.environ.get('OWNED_KF8_FIXTURE')
    if owned:
        shutil.copyfile(owned, source / 'owned.azw3')
        cases.append('owned.azw3')
    for ext in ('epub', 'kepub', 'mobi', 'azw3', 'htmlz', 'txtz', 'docx'):
        name = 'plugboard.' + ext
        shutil.copyfile(source / ('book.' + ext), source / name)
        cases.append(name)
    for name in cases:
        src = source / name
        ext = src.suffix[1:]
        mi = Metadata('Library ' + name, ['First Reader', 'Second Writer'])
        mi.publisher = 'Library Press'
        mi.tags = ['Shelf', 'Travel']
        # Stock preserves the edition's embedded ASIN on send.
        mi.set_identifier('amazon', 'DIFFERENT-LIBRARY-ID')
        mi.languages = ['fra']
        rules = {}
        if name.startswith('plugboard.'):
            rules = {ext: {'any device': [['Wrong device', 'title']], 'FOLDER_DEVICE': [
                ["program: $publisher & ' - ' & $title", 'title'],
                ['Original title was {title}', 'publisher'], ['Edited One & Edited Two', 'authors'],
            ]}}
        api.set_pref('plugboards', rules)
        i = api.create_book_entry(mi)
        api.add_format(i, ext, str(src))
        if name != 'no-library-cover.azw3':
            api.set_cover({i: (root / 'after.jpg').read_bytes()})
        immutable = Path(api.format_abspath(i, ext))
        digest = hashlib.sha256(immutable.read_bytes()).digest()
        stock, native = (root / label / name for label in ('stock', 'native'))
        stock.mkdir(parents=True)
        native.mkdir(parents=True)
        device = FOLDER_DEVICE(str(stock))
        device.set_progress_reporter(None)
        device.open(None, api.library_id)

        class Session:
            connected_device = device

            def device_or_fail(self):
                return self.connected_device

        temp = root / ('book.' + ext)
        shutil.copyfile(immutable, temp)
        [(path, *_)] = DeviceManager._upload_books(
            Session(),
            [str(temp)],
            [name],
            metadata=[api.get_metadata(i, get_cover=True)],
            plugboards=rules,
        )
        stock_path = Path(path)
        output = subprocess.check_output(
            [executable, 'Folder', native, lib], env=dict(os.environ, FIXTURE_BOOK_ID=str(i))
        )
        native_path = native / json.loads(output)[0]['path']
        assert (
            hashlib.sha256(immutable.read_bytes()).digest()
            == digest
            == hashlib.sha256(src.read_bytes()).digest()
        )
        expected_title = (mi.publisher + ' - ' + mi.title) if rules else mi.title
        expected_authors = ['Edited One', 'Edited Two'] if rules else mi.authors
        expected_publisher = ('Original title was ' + mi.title) if rules else mi.publisher
        if name in ('book.pobi', 'invalid.docx', 'no-exth.azw', 'owned.azw3'):
            assert native_path.read_bytes() == stock_path.read_bytes() == src.read_bytes(), name
        else:
            for delivered in (stock_path, native_path):
                with delivered.open('rb') as stream:
                    read = get_metadata(stream, ext)
                assert (read.title, read.authors) == (expected_title, expected_authors), (
                    name,
                    delivered,
                    read.title,
                    read.authors,
                )
                if ext not in ('docx',):
                    assert read.publisher == expected_publisher, (name, delivered, read.publisher)
                if read.cover_data[1]:
                    red, _, blue = (
                        Image
                        .open(BytesIO(read.cover_data[1]))
                        .convert('RGB')
                        .resize((1, 1))
                        .getpixel((0, 0))
                    )
                    assert (
                        blue > red
                        if ext == 'docx' or name == 'no-library-cover.azw3'
                        else red > blue
                    ), (name, delivered, red, blue)
                elif ext not in ('docx', 'kepub'):
                    raise AssertionError(('missing delivered cover', name, delivered))
                if ext in ('docx', 'htmlz', 'txtz', 'epub', 'kepub'):
                    with ZipFile(src) as original, ZipFile(delivered) as exported:
                        pages = [
                            member
                            for member in original.namelist()
                            if member.endswith(('.xhtml', '.html', '.txt'))
                            or member == 'word/document.xml'
                        ]
                        assert pages and all(
                            original.read(member) == exported.read(member) for member in pages
                        ), (name, pages)
                else:
                    initial, after = records(src), records(delivered)
                    assert b'DIFFERENT-LIBRARY-ID' not in after[0]
                    assert ('calibre:' + api.get_metadata(i).uuid).encode() in after[0], (
                        name,
                        'missing catalogue uuid',
                    )
                    count = struct.unpack_from('>H', initial[0], 8)[0]
                    assert after[1 : 1 + count] == initial[1 : 1 + count], (
                        name,
                        'Palm body records',
                    )
                    if ext == 'azw4':
                        assert pdf == after[1][20:]
                    if name == 'protected.mobi':
                        offset, entries = struct.unpack_from('>II', after[0], 0xA8)
                        assert (
                            after[0][12:14] == b'\0\2'
                            and entries == 1
                            and after[0][offset : offset + 48] == protection
                        )
        print('Matched', name, flush=True)
    db.close()


if __name__ == '__main__':
    if len(sys.argv) == 4:
        compare(*(Path(p) for p in sys.argv[1:]))
    else:
        import json

        crate = Path(__file__).resolve().parents[1]
        bins = Path(os.environ['CALIBRE_BIN_DIR']).resolve()
        meta = json.loads(
            subprocess.check_output([
                'cargo',
                'metadata',
                '--no-deps',
                '--format-version',
                '1',
                '--manifest-path',
                crate / 'Cargo.toml',
            ])
        )
        subprocess.run(
            [
                'cargo',
                'build',
                '--locked',
                '--quiet',
                '--example',
                'mounted_fixture',
                '--manifest-path',
                crate / 'Cargo.toml',
            ],
            check=True,
        )
        exe = (
            Path(meta['target_directory'])
            / 'debug/examples'
            / ('mounted_fixture.exe' if os.name == 'nt' else 'mounted_fixture')
        )
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(
                os.environ,
                CALIBRE_CONFIG_DIRECTORY=tmp + '/conf',
                CALIBRE_CACHE_DIRECTORY=tmp + '/cache',
            )
            env.pop('CALIBRE_DEVELOP_FROM', None)
            runner = "import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))"
            subprocess.run(
                [bins / 'calibre-debug', '-c', runner, '--', __file__, tmp, exe, bins], env=env, check=True
            )
