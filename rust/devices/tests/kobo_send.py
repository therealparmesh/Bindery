"""Compare public stock DeviceManager + Kobo upload_books with Rune's mounted-send path."""

import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from zipfile import ZipFile


def make_reader(root, dbver, id, state, model):
    (root / '.kobo').mkdir(parents=True)
    (root / '.kobo/version').write_text('Reader,board,4.40.1,0,0,00000000-0000-0000-0000-000000000' + model)
    dbpath = root / '.kobo/KoboReader.sqlite'
    with sqlite3.connect(dbpath) as db:
        db.executescript(
            'CREATE TABLE dbversion(version); CREATE TABLE content(ContentID, BookID, ContentType, Accessibility, IsDownloaded, ___FileSize, ImageID, Title, Attribution, MimeType);'
        )
        db.execute('INSERT INTO dbversion VALUES (?)', (dbver,))
        for path, access, download in [(id, *state), ('file:///mnt/onboard/Other', 1, 0)]:
            db.execute('INSERT INTO content VALUES (?,NULL,6,?,?,17,NULL,NULL,NULL,NULL)', (path, access, download))
    return dbpath


def describe(file):
    from lxml import etree

    p = lambda tag: '{*}' + tag
    with ZipFile(file) as z:
        opf = etree.fromstring(z.read(etree.fromstring(z.read('META-INF/container.xml')).find('.//' + p('rootfile')).get('full-path')))
        pages = [n for n in z.namelist() if n.endswith(('.html', '.xhtml', '.htm'))]
        elements = [etree.fromstring(z.read(n)) for n in pages]
        return dict(
            title=opf.find('.//' + p('title')).text,
            authors=[e.text for e in opf.findall('.//' + p('creator'))],
            marked=any(e.xpath('//*[@class="koboSpan"]') for e in elements),
            chapters=[z.read(n) for n in pages if 'Unchanged source paragraph.' in z.read(n).decode(errors='replace')],
            text=' '.join(''.join(e.itertext()) for e in elements),
            css='\n'.join(z.read(n).decode(errors='replace') for n in z.namelist() if n.endswith('.css')),
        )


def compare(tmp, exe):
    if not __debug__:
        raise RuntimeError('The stock comparison requires Python assertions')
    from calibre.constants import numeric_version
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.kobo.driver import KOBOTOUCH
    from calibre.devices.kobo.db import Database
    from calibre.ebooks.metadata.book.base import Metadata
    from calibre.gui2.device import DeviceManager
    from calibre.gui2.library.models import BooksModel
    from calibre.ebooks.metadata.meta import get_metadata
    from calibre.ebooks.oeb.polish.kepubify import kepubify_path
    from types import SimpleNamespace
    from shutil import copyfile
    from PIL import Image

    assert numeric_version == (9, 20, 0)
    bins = Path(os.environ['CALIBRE_BIN_DIR'])
    conf = Path(os.environ['CALIBRE_CONFIG_DIRECTORY'])
    conf.mkdir(exist_ok=True)
    html = tmp / 'Source.html'
    html.write_text(
        '<html><head><title>Onboard source</title></head><body><h2>Chapter</h2><p>Unchanged source paragraph.</p><p>Second sentence.</p></body></html>'
    )
    original = tmp / 'Source.epub'
    subprocess.run([bins / 'ebook-convert', html, original], stdout=subprocess.DEVNULL, check=True)
    kepub = tmp / 'Source.kepub'
    kepubify_path(str(original), outpath=str(kepub))
    dual = tmp / 'Source.kepub.epub'
    copyfile(kepub, dual)
    red = tmp / 'red.jpg'
    Image.new('RGB', (140, 220), 'red').save(red)
    library = tmp / 'Library'
    db = LibraryDatabase(str(library))
    api = db.new_api
    defaults = KOBOTOUCH.settings()
    encrypted = tmp / 'Encrypted.epub'
    copyfile(original, encrypted)
    with ZipFile(encrypted, 'a') as z:
        z.writestr(
            'META-INF/encryption.xml',
            '<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/><CipherData><CipherReference URI="protected.bin"/></CipherData></EncryptedData></encryption>',
        )
        z.writestr('protected.bin', bytes(range(96)))
    sources = [original, kepub, dual, encrypted]
    cases = [(f'{i}-{slot}-{on}', i, slot, dict(kepubify=on)) for i in range(3) for slot in ('main', 'carda') for on in (True, False)]
    cases.extend([
        ('encrypted', 3, 'main', {'kepubify': True}),
        ('both-stock-order', 4, 'main', {'kepubify': False}),
        ('both-epub-first', 4, 'carda', {'kepubify': False, 'format_map': ['epub', 'kepub']}),
    ])
    cases.extend(
        (k, 0, 'main', v)
        for k, v in [
            ('disabled-template', {'kepubify': True, 'template_for_kepubify': 'false'}),
            ('field-template', {'kepubify': True, 'template_for_kepubify': '{publisher}'}),
            ('tag-template', {'kepubify': True, 'template_for_kepubify': '{tags:contains(Kobo,yes,no)}'}),
            ('negative-tag', {'kepubify': True, 'template_for_kepubify': '{tags:contains(Excluded,yes,no)}'}),
            ('keep-size', {'kepubify': True, 'override_kobo_replace_existing': False}),
            ('tombstone-string', {'kepubify': False}),
            ('tombstone-number', {'kepubify': True}),
            ('old-schema', {'kepubify': False}),
            (
                'hyphenate',
                {
                    'kepubify': True,
                    'affect_hyphenation': True,
                    'hyphenation_min_chars': 8,
                    'hyphenation_min_chars_before': 4,
                    'hyphenation_min_chars_after': 2,
                    'hyphenation_limit_lines': 3,
                },
            ),
            ('disable-hyphens', {'kepubify': True, 'affect_hyphenation': True, 'disable_hyphenation': True}),
            (
                'css-epub',
                {
                    'kepubify': False,
                    'modify_css': True,
                    'per_device_css': json.dumps({'pid=-1': 'p { color: #424242; }', 'pid=16936': 'p { color: #626262; }'}),
                },
            ),
            (
                'css-kepub',
                {'kepubify': True, 'modify_css': True, 'per_device_css': json.dumps({'pid=-1': 'p { color: #424242; }', 'pid=16936': 'p { color: #626262; }'})},
            ),
            ('cache-clear', {'kepubify': True}),
            ('tolino-common-id', {'kepubify': True}),
            ('program-tag', {'kepubify': True, 'template_for_kepubify': "program: contains(field('tags'), 'Kobo', 'yes', 'no')"}),
            ('program-branches', {'kepubify': True, 'template_for_kepubify': "program: t=$tags; if '^kob' inlist t then 'yes' else 'no' fi"}),
            ('program-skip', {'kepubify': True, 'template_for_kepubify': "program: t=$tags; if 'Excluded' in t then 1 else 0 fi"}),
            ('program-lazy', {'kepubify': True, 'template_for_kepubify': "program: test($title, 'yes', 1/0)"}),
            ('program-negative', {'kepubify': True, 'template_for_kepubify': "program: contains($tags, 'Excluded', 'yes', 'no')"}),
        ]
    )
    ids = []
    for source in sources:
        # Stock imports the final extension from the original filename.
        mi = Metadata('Saved ' + str(len(ids)), ['Screen Reader'])
        mi.tags = ['Kobo']
        mi.publisher = 'Library'
        i = api.create_book_entry(mi)
        fmt = source.suffix[1:].upper()
        api.add_format(i, fmt, str(source))
        api.set_cover({i: red.read_bytes()})
        ids.append(i)
    both = api.create_book_entry(Metadata('Saved 4', ['Screen Reader']))
    api.add_format(both, 'EPUB', str(original))
    api.add_format(both, 'KEPUB', str(kepub))
    api.set_cover({both: red.read_bytes()})
    ids.append(both)

    def seed_cache(d, root, content):
        img = d.imageid_from_contentid(content)
        fn = Path(d.images_path(str(root), img) + ' - N3_FULL.parsed')
        fn.parent.mkdir(parents=True, exist_ok=True)
        fn.write_bytes(b'old jacket')
        keep = fn.parent / 'different-book - N3_FULL.parsed'
        keep.write_bytes(b'unrelated cover')
        return fn, keep

    for label, n, slot, settings in cases:
        base = tmp / label
        i = ids[n]
        order = settings.get('format_map') or list(defaults.format_map)
        [chosen], missing = BooksModel.get_preferred_formats_from_ids(SimpleNamespace(db=db), [i], order)
        assert not missing
        fmt = Path(chosen).suffix[1:].lower()
        prefs = dict(settings, upload_covers=False)
        mi = api.get_metadata(i)
        mi.cover = str(base / 'cover.jpg')
        d = KOBOTOUCH(None)
        product = 0x4237 if label == 'tolino-common-id' else 0x4228
        d.detected_device = SimpleNamespace(idProduct=product)
        d.debugging_title = ''
        d.fwversion = (4, 40, 1)
        d.dbversion = 52 if label == 'old-schema' else 170
        d.device_model_id = '693' if label == 'tolino-common-id' else '388'
        d._main_prefix = str(base / 'stock/Main') + os.sep
        d._card_a_prefix = str(base / 'stock/Card') + os.sep
        d._card_b_prefix = None
        d.set_progress_reporter(None)
        d.get_pref = lambda key: prefs.get(key, getattr(defaults, key))
        d.files_to_rename_to_kepub = set()
        forconvert = (
            settings['kepubify'] and fmt == 'epub' and label not in ('disabled-template', 'negative-tag', 'encrypted', 'tolino-common-id', 'program-negative', 'program-skip')
        )
        name = 'Book.' + fmt
        d.files_to_rename_to_kepub = {mi.uuid} if forconvert else set()
        (base / 'stock/Main').mkdir(parents=True)
        (base / 'stock/Card').mkdir()
        actual_slot = None if slot == 'main' else slot
        mount = Path(d._main_prefix if slot == 'main' else d._card_a_prefix)
        target = Path(d.create_upload_path(str(mount), mi, name, create_dirs=False)).relative_to(mount)
        content = 'file:///mnt/' + ('onboard/' if slot == 'main' else 'sd/') + target.as_posix()
        values = (1, 'false') if label == 'tombstone-string' else ((1, 0) if label == 'tombstone-number' else (-1, 'true'))
        srcfile = Path(api.format_abspath(i, fmt))
        before = srcfile.read_bytes()
        stockdb = make_reader(Path(d._main_prefix), d.dbversion, content, values, d.device_model_id)
        d.db_manager = Database(str(stockdb))
        if label.startswith('css-'):
            (Path(d._main_prefix) / 'kobo_extra.css').write_text('p { color: #234567; }')
        if label == 'cache-clear':
            old, keep = seed_cache(d, mount, content)
        copyfile(red, mi.cover)
        transfer = base / ('temp.' + fmt)
        copyfile(srcfile, transfer)

        class Session:
            connected_device = d

            def device_or_fail(self):
                return d

        [(stockfile, _)] = DeviceManager._upload_books(Session(), [str(transfer)], [name], on_card=actual_slot, metadata=[mi], plugboards={})
        stockfile = Path(stockfile)
        assert stockfile.relative_to(mount) == target, (label, stockfile, target)
        golden = describe(stockfile)
        assert (
            golden['title'] == 'Saved ' + str(n) and golden['authors'] == ['Screen Reader'] and golden['marked'] == (fmt == 'kepub' or n == 2 or forconvert)
        ), (label, golden)
        if label == 'cache-clear':
            assert not old.exists() and keep.read_bytes() == b'unrelated cover'

        def equivalence(path, result):
            with path.open('rb') as f:
                m = get_metadata(f, 'epub')
                if label != 'encrypted':
                    from io import BytesIO

                    r, g, b = Image.open(BytesIO(m.cover_data[1])).convert('RGB').resize((1, 1)).getpixel((0, 0))
                    assert r > 180 and g < 50 and b < 50, (label, 'jacket', r, g, b)
            if label == 'encrypted':
                with ZipFile(path) as z:
                    assert z.read('protected.bin') == bytes(range(96)) and 'META-INF/encryption.xml' in z.namelist()
            css = result['css'].replace(' ', '').lower()
            if label.startswith('css-'):
                # KEPUB wraps CSS in style nodes, while ordinary EPUB edits its stylesheets.
                with ZipFile(path) as z:
                    css += ''.join(z.read(p).decode(errors='replace') for p in z.namelist() if p.endswith(('.html', '.xhtml')))
                assert all(k in css for k in ('#234567', '#424242', '#626262')), (label, css[:250])
            if label in ('hyphenate', 'disable-hyphens'):
                with ZipFile(path) as z:
                    all_text = ''.join(z.read(p).decode(errors='replace') for p in z.namelist() if p.endswith(('.html', '.xhtml', '.css'))).replace(' ', '')
                phrase = 'hyphens:none' if label == 'disable-hyphens' else 'hyphenate-limit-chars:842'
                assert phrase in all_text, (label, phrase)

        equivalence(stockfile, golden)

        def selected(dbpath):
            with sqlite3.connect(dbpath) as db:
                rec = db.execute('SELECT ___FileSize FROM content WHERE ContentID=?', (content,)).fetchone()
                assert db.execute("SELECT ___FileSize FROM content WHERE ContentID='file:///mnt/onboard/Other'").fetchone() == (17,)
            return rec[0] if rec else None

        updated = selected(stockdb)
        expect = None if 'tombstone' in label else (17 if label in ('keep-size', 'old-schema') else stockfile.stat().st_size)
        assert updated == expect, (label, updated, expect)
        if str(exe) != 'record':
            main = base / 'native/Main'
            card = base / 'native/Card'
            card.mkdir(parents=True)
            actualdb = make_reader(main, d.dbversion, content, values, d.device_model_id)
            (conf / 'device_drivers_KOBOTOUCH.py.json').write_text(json.dumps(prefs))
            env = dict(os.environ, FIXTURE_BOOK_ID=str(i), FIXTURE_SONY_MAIN=str(main), FIXTURE_USB_PRODUCT=str(product))
            out = main
            if slot != 'main':
                env['FIXTURE_READER_CARD'] = '1'
                out = card
            if label.startswith('css-'):
                (main / 'kobo_extra.css').write_text('p { color: #234567; }')
            if label == 'cache-clear':
                d._main_prefix = str(main) + os.sep
                d._card_a_prefix = str(card) + os.sep
                old, keep = seed_cache(d, out, content)
            [sent] = json.loads(subprocess.check_output([exe, 'KOBOTOUCH', out, library], env=env))
            assert sent['path'] == target.as_posix(), (label, sent, target)
            native = out / target
            result = describe(native)
            equivalence(native, result)
            if label == 'cache-clear':
                assert not old.exists() and keep.read_bytes() == b'unrelated cover'
            assert (golden['title'], golden['authors'], golden['marked']) == (result['title'], result['authors'], result['marked']), (label, result)
            assert 'Unchanged source paragraph.' in result['text'] and 'Second sentence.' in result['text']
            if not forconvert:
                assert golden['chapters'] == result['chapters'], label
            assert srcfile.read_bytes() == before
            assert selected(actualdb) == (native.stat().st_size if updated == stockfile.stat().st_size else updated), (label, selected(actualdb), updated)
        print('SEND_CASE', label, target.as_posix(), flush=True)
    db.close()


if __name__ == '__main__':
    if len(sys.argv) == 3:
        compare(Path(sys.argv[1]), Path(sys.argv[2]))
    else:
        crate = Path(__file__).resolve().parents[1]
        exe = 'record'
        if '--record' not in sys.argv:
            subprocess.run(['cargo', 'build', '--locked', '--quiet', '--manifest-path', crate / 'Cargo.toml', '--example', 'mounted_fixture'], check=True)
            meta = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', crate / 'Cargo.toml']))
            exe = Path(meta['target_directory']) / 'debug/examples' / ('mounted_fixture.exe' if os.name == 'nt' else 'mounted_fixture')
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=tmp + '/cfg', CALIBRE_CACHE_DIRECTORY=tmp + '/cache')
            env.pop('CALIBRE_DEVELOP_FROM', None)
            runner = "import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))"
            subprocess.run([Path(env['CALIBRE_BIN_DIR']) / 'calibre-debug', '-c', runner, '--', __file__, tmp, exe], env=env, check=True)
