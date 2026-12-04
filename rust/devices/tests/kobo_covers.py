"""Record Kobo 9.20 firmware cover-cache behavior, then send through the native mounted device."""

import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile


def cases():
    defaults = dict(product=0x4163, model='', db=170, fw='4.40.1', card=False, legacy=False, record='missing', prefs={'upload_covers': True, 'kepubify': False})
    for product in (
        0x4203,
        0x4226,
        0x4193,
        0x4213,
        0x4227,
        0x4225,
        0x4228,
        0x4235,
        0x4233,
        0x4236,
        0x4229,
        0x4173,
        0x4223,
        0x4232,
        0x4234,
        0x4183,
        0x4230,
        0x4231,
        0x4163,
        0x4224,
        0x4238,
        0x4239,
        0x5237,
        0x5238,
        0x5239,
    ):
        yield f'product-{product:04x}', dict(defaults, product=product)
    for model in (390, 391, 393, 690, 691, 693):
        yield f'shared-{model}', dict(defaults, product=0x4237, model=str(model))
    yield 'shared-tolino-epub', dict(defaults, product=0x4237, model='693', prefs={'upload_covers': True, 'kepubify': True})
    for db in (53, 54, 81, 82, 100, 101, 300, 301):
        yield f'schema-{db}', dict(defaults, db=db)
    for version, fw in ((76, '2.9.0'), (77, '2.4.0'), (77, '2.4.1'), (77, '2.8.9'), (77, '2.9.0')):
        yield f'card-{version}-{fw}', dict(defaults, db=version, fw=fw, card=True)
    for db in (190, 191, 207, 208):
        yield f'tolino-{db}', dict(defaults, product=0x5238, db=db, card=db == 208)
    for record in ('existing', 'null'):
        yield record, dict(defaults, record=record)
    for label, values in [
        ('disabled', {}),
        ('epub-to-kepub', {'upload_covers': True, 'kepubify': True}),
        ('aspect', {'keep_cover_aspect': True}),
        ('letterbox', {'keep_cover_aspect': True, 'letterbox_fs_covers': True, 'letterbox_fs_covers_color': '#1962b0'}),
        ('gray', {'upload_grayscale': True}),
        ('gray-png', {'upload_grayscale': True, 'png_covers': True}),
        ('dither', {'upload_grayscale': True, 'dithered_covers': True, 'png_covers': True}),
        ('ignored-options', {'png_covers': True, 'dithered_covers': True, 'letterbox_fs_covers': True}),
    ]:
        prefs = dict(defaults['prefs'], **values) if label != 'disabled' else {'kepubify': False}
        yield label, dict(defaults, prefs=prefs)
    for record in ('missing', 'existing', 'null'):
        yield 'legacy-' + record, dict(defaults, legacy=True, product=0x4165, record=record, prefs={})
    yield 'legacy-partial', dict(defaults, legacy=True, product=0x4165, record='partial', prefs={})
    yield 'legacy-card', dict(defaults, legacy=True, product=0x4161, card=True, record='existing', prefs={'extra_customization': ['tags', True, False]})
    yield 'legacy-disabled', dict(defaults, legacy=True, product=0x4162, record='existing', prefs={'extra_customization': ['tags', False, True]})


def layout(root, case, path, content_id):
    main, card = root / 'Main', root / 'Card'
    db = main / '.kobo/KoboReader.sqlite'
    db.parent.mkdir(parents=True)
    (main / '.kobo/version').write_text('sample,board,' + case['fw'] + ',0,0,00000000-0000-0000-0000-000000000' + case['model'])
    card.mkdir()
    with sqlite3.connect(db) as c:
        c.executescript('CREATE TABLE dbversion(version INTEGER); CREATE TABLE content(ContentID, BookID, ImageId, Title, Attribution, MimeType);')
        c.execute('INSERT INTO dbversion VALUES(?)', (case['db'],))
        if case['record'] != 'missing':
            c.execute('INSERT INTO content VALUES (?,NULL,?,NULL,NULL,NULL)', (content_id, None if case['record'] == 'null' else 'Firmware-existing.id'))
    if case['legacy']:
        folder = main / '.kobo/images'
        folder.mkdir()
        for suffix in (
            'iPhoneThumbnail',
            'bbMediumGridList',
            'NickelBookCover',
            'N3_LIBRARY_FULL',
            'N3_LIBRARY_GRID',
            'N3_LIBRARY_LIST',
            'N3_FULL',
            'N3_SOCIAL_CURRENTREAD',
        ):
            if case['record'] != 'partial' or suffix == 'N3_FULL':
                (folder / ('Firmware-existing.id - ' + suffix + '.parsed')).write_bytes(b'untouched')
    slot = card if case['card'] else main
    return main, card, slot


def measure(main, card):
    from PIL import Image

    metrics = {}
    for prefix, storage in [('Main', main), ('Card', card)]:
        for directory in ('.kobo/images', '.kobo-images', 'koboExtStorage'):
            for path in (storage / directory).rglob('*'):
                if not path.is_file():
                    continue
                key = prefix + '/' + path.relative_to(storage).as_posix()
                if path.read_bytes() == b'untouched':
                    metrics[key] = None
                    continue
                with Image.open(path) as img:
                    w, h = img.size
                    rgb = img.convert('RGB')
                    pixels = [rgb.getpixel((x, y)) for x, y in [(0, 0), (w // 2, h // 2), (w // 4, h // 2), (w - 1, h - 1)]]
                    if img.format == 'PNG':
                        pixels.extend(rgb.crop((w // 2, h // 2, w // 2 + 8, h // 2 + 8)).getdata())
                    metrics[key] = (img.format, w, h, pixels, len(set(rgb.getdata())) if img.format == 'PNG' else 0)
    return metrics


def compare(tmp, exe):
    from calibre.constants import numeric_version
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.kobo.driver import KOBO, KOBOTOUCH
    from calibre.devices.kobo.db import Database
    from calibre.ebooks.metadata.book.base import Metadata
    from PIL import Image
    from types import SimpleNamespace

    if not __debug__:
        raise RuntimeError('The stock comparison requires Python assertions')
    assert numeric_version == (9, 20, 0)
    bins = Path(os.environ['CALIBRE_BIN_DIR'])
    cfg = Path(os.environ['CALIBRE_CONFIG_DIRECTORY'])
    cfg.mkdir(exist_ok=True)
    library = tmp / 'Library'
    html = tmp / 'book.html'
    html.write_text('<html><head><title>Cache fixture</title></head><body><p>Kobo book.</p></body></html>')
    epub = tmp / 'book.epub'
    subprocess.run([bins / 'ebook-convert', html, epub], check=True, stdout=subprocess.DEVNULL)
    image = Image.new('RGB', (14, 28), (79, 121, 175))
    image.save(tmp / 'cover.jpg', 'JPEG', quality=96)
    lib = LibraryDatabase(str(library))
    api = lib.new_api
    i = api.create_book_entry(Metadata('Cache.v2', ['Reader']))
    api.add_format(i, 'EPUB', str(epub))
    api.set_cover({i: (tmp / 'cover.jpg').read_bytes()})
    mi = api.get_metadata(i)
    mi.cover = str(tmp / 'cover.jpg')
    stock_defaults = KOBOTOUCH.settings()
    generated = 0
    for name, case in cases():
        typ = KOBO if case['legacy'] else KOBOTOUCH
        d = typ(None)
        d.debugging_title = ''
        d.detected_device = SimpleNamespace(idProduct=case['product'])
        d.device_model_id = case['model']
        d.fwversion = tuple(map(int, case['fw'].split('.')))
        d.dbversion = case['db']
        d._main_prefix = d._card_a_prefix = str(tmp) + os.sep
        prefs = case['prefs']
        d.files_to_rename_to_kepub = {mi.uuid} if prefs.get('kepubify') and not d.isTolinoDevice() else set()
        path = Path(d.create_upload_path(str(tmp), mi, epub.name, create_dirs=False)).relative_to(tmp).as_posix()
        prefix = 'file:///mnt/' + ('sd/' if case['card'] else 'onboard/')
        main, card, slot = layout(tmp / name / 'stock', case, path, prefix + path)
        d._main_prefix = str(main) + os.sep
        d._card_a_prefix = str(card) + os.sep
        d.db_manager = Database(str(main / '.kobo/KoboReader.sqlite'))
        if case['legacy']:
            d.settings = lambda: SimpleNamespace(extra_customization=prefs.get('extra_customization', KOBO.EXTRA_CUSTOMIZATION_DEFAULT))
        else:
            d.get_pref = lambda key: prefs.get(key, getattr(stock_defaults, key))
        dest = slot / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        d.upload_cover(str(dest.parent), dest.stem, mi, str(dest))
        expected = measure(main, card)
        generated += sum(v is not None for v in expected.values())
        if str(exe) != 'record':
            main, card, slot = layout(tmp / name / 'native', case, path, prefix + path)
            (cfg / f'device_drivers_{typ.__name__}.py.json').write_text(json.dumps(prefs))
            env = dict(os.environ, FIXTURE_SONY_MAIN=str(main), FIXTURE_USB_PRODUCT=str(case['product']))
            if case['card']:
                env['FIXTURE_READER_CARD'] = '1'
            [row] = json.loads(subprocess.check_output([exe, typ.__name__, slot, library], env=env))
            assert row['path'] == path and (slot / path).is_file(), (name, row, path)
            actual = measure(main, card)
            assert actual.keys() == expected.keys(), (name, actual.keys(), expected.keys())
            for filename, ref in expected.items():
                value = actual[filename]
                if ref is None:
                    assert value is None, (name, filename, value)
                    continue
                assert value and ref[:3] == value[:3], (name, filename, ref, value)
                assert all(abs(a - b) <= 4 for rgb1, rgb2 in zip(ref[3], value[3]) for a, b in zip(rgb1, rgb2)), (name, filename, ref, value)
                assert value[4] == ref[4], (name, filename, ref, value)
        print('COVER_CASE', name, len(expected), flush=True)
    assert generated > 100, generated
    print('Verified', generated, 'firmware covers across', len(list(cases())), 'cases.')
    lib.close()


if __name__ == '__main__':
    if len(sys.argv) == 3:
        compare(Path(sys.argv[1]), Path(sys.argv[2]))
    else:
        crate = Path(__file__).resolve().parents[1]
        exe = 'record'
        if '--record' not in sys.argv:
            subprocess.run(['cargo', 'build', '--quiet', '--locked', '--manifest-path', crate / 'Cargo.toml', '--example', 'mounted_fixture'], check=True)
            info = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', crate / 'Cargo.toml']))
            exe = Path(info['target_directory']) / 'debug/examples' / ('mounted_fixture.exe' if os.name == 'nt' else 'mounted_fixture')
        bins = Path(os.environ['CALIBRE_BIN_DIR']).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=tmp + '/conf', CALIBRE_CACHE_DIRECTORY=tmp + '/cache')
            env.pop('CALIBRE_DEVELOP_FROM', None)
            runner = "import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))"
            subprocess.run([bins / 'calibre-debug', '-c', runner, '--', __file__, tmp, exe], env=env, check=True)
