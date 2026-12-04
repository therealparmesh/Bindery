"""Compare the stock GUI's send decision and Folder Device with Rune's native conversion and mounted send."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from zipfile import ZipFile

# accepted formats, available library files, user consent, previous input and expected result
CASES = (
    ('decline', 'epub,pdf', ('txt',), False, None, 'declined', ('txt', 'epub')),
    ('convert', 'unwritable,epub,pdf', ('txt',), True, None, 'sent', ('txt', 'epub')),
    ('as-is', 'epub,txt', ('txt',), False, None, 'sent', None),
    ('preferred direct', 'txt,html', ('html', 'txt'), False, None, 'sent', None),
    ('no output', 'custom', ('txt',), True, None, 'unavailable', None),
    ('no input', 'epub', ('bin',), True, None, 'unavailable', None),
    ('default input', 'epub', ('html', 'txt'), True, None, 'sent', ('html', 'epub')),
    ('last input', 'epub', ('html', 'txt'), True, 'txt', 'sent', ('txt', 'epub')),
    ('old last input', 'epub', ('html', 'txt'), True, 'old:txt', 'sent', ('txt', 'epub')),
    ('global input order', 'epub', ('html', 'txt'), True, 'global:txt', 'sent', ('txt', 'epub')),
)
DATA = {
    'html': b'<html><head><title>Orchard</title></head><body><p>MARKERHTML</p></body></html>',
    'txt': b'MARKERTXT\n',
    'bin': b'raw test payload',
}


def fixtures(root, formats, previous):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata

    db = LibraryDatabase(str(root / 'Library'))
    api = db.new_api
    mi = Metadata('Orchard', ['A. Writer'])
    i = api.create_book_entry(mi)
    for f in formats:
        api.add_format(i, f, io.BytesIO(DATA[f]), run_hooks=False)
    if previous and previous.startswith('global:'):
        from calibre.utils.config_base import prefs

        prefs['input_format_order'] = [previous.split(':')[1].upper(), 'HTML']
    elif previous:
        if previous.startswith('old:'):
            val = repr({'gui_preferred_input_format': previous.split(':')[1]}).encode()
        else:
            val = b'json:' + json.dumps({'gui_preferred_input_format': previous}).encode()
        api.set_conversion_options({i: val}, fmt='PIPE')
    return db, i


def stock(root, db, i, accepted, consent):
    from calibre.devices.folder_device.driver import FOLDER_DEVICE
    from calibre.ebooks.conversion.config import get_input_format_for_book
    from calibre.gui2 import device as gui
    from calibre.gui2.library.models import BooksModel

    model = SimpleNamespace(db=db)
    model.get_preferred_formats_from_ids = lambda *a, **kw: BooksModel.get_preferred_formats_from_ids(model, *a, **kw)
    model.metadata_for = lambda *a, **kw: BooksModel.metadata_for(model, *a, **kw)
    folder = FOLDER_DEVICE(str(root / 'Reader'))
    folder.set_progress_reporter(None)
    folder.open(None, db.new_api.library_id)

    class Manager:
        is_device_connected = True
        connected_device = folder

        def device_or_fail(self):
            return folder

    manager = Manager()
    original_settings = folder.settings

    def settings():
        result = original_settings()
        result.format_map = accepted.split(',')
        return result

    folder.settings = settings
    result = {'status': None, 'offer': None, 'path': None}

    def ask(message, titles):
        assert titles == ['Orchard']
        result['status'] = 'declined'
        # The output is selected by the stock sync action below; the prompt lists book titles.
        return consent

    def impossible(*a, **kw):
        result['status'] = 'unavailable'
        return SimpleNamespace(exec=lambda: 0)

    def send(files, names, metadata, card, **kw):
        if not files:
            return
        [(path, *_)] = gui.DeviceManager._upload_books(manager, files, names, metadata=metadata, plugboards={})
        result.update(status='sent', path=str(Path(path).relative_to(root / 'Reader')))

    def convert(ids, card, fmt):
        assert ids == [i]
        original = get_input_format_for_book(db, i)[0]
        result['offer'] = (original, fmt)
        dest = root / ('out.' + fmt)
        subprocess.run(
            [Path(os.environ['CALIBRE_BIN_DIR']) / 'ebook-convert', db.new_api.format_abspath(i, original), dest],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        db.new_api.add_format(i, fmt, str(dest), run_hooks=False)
        gui.DeviceMixin.sync_to_device(window, card, False, send_ids=[i], do_auto_convert=False)

    window = SimpleNamespace(
        library_view=SimpleNamespace(_model=model),
        current_db=db,
        device_manager=manager,
        status_bar=SimpleNamespace(show_message=lambda *a: None),
        update_thumbnail=lambda mi: None,
        upload_books=send,
        auto_convert_question=ask,
        iactions={'Convert Books': SimpleNamespace(auto_convert=convert)},
    )
    previous = gui.warning_dialog
    try:
        gui.warning_dialog = impossible
        gui.DeviceMixin.sync_to_device(window, None, False, send_ids=[i])
    finally:
        gui.warning_dialog = previous
    return result


def inspect(root, api, i, result, formats):
    from calibre.ebooks.metadata.epub import get_quick_metadata

    for f in formats:
        assert (
            hashlib.sha256(Path(api.format_abspath(i, f)).read_bytes()).digest() == hashlib.sha256(DATA[f]).digest()
        ), f
    path = result['path']
    if not path:
        assert not any(p.is_file() for p in (root / 'Reader').rglob('*'))
        return None
    output = root / 'Reader' / path
    ext = output.suffix[1:]
    if ext == 'epub':
        with ZipFile(output) as z:
            text = ''.join(z.read(n).decode(errors='replace') for n in z.namelist() if n.endswith(('.xhtml', '.html')))
        with output.open('rb') as f:
            mi = get_quick_metadata(f)
            assert mi.title == 'Orchard' and mi.authors == ['A. Writer'], (mi.title, mi.authors)
        assert api.has_format(i, 'epub')
    else:
        text = output.read_text()
    return ext, sorted(set(re.findall('MARKER[A-Z]+', text)))


def compare(exe):
    from calibre.gui2 import Application
    from calibre.utils.config_base import prefs

    app = Application([])
    if exe != '--record':
        with tempfile.TemporaryDirectory() as prefs_dir:
            gui = Path(prefs_dir) / 'gui.json'
            gui.write_text(
                json.dumps(
                    {
                        'questions_to_auto_skip': ['another_question'],
                        'disabled_confirmation_descriptions': {'question:another_question': {'title': 'Other'}},
                    }
                )
            )
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=prefs_dir)
            for operation, enabled in [('show', False), ('on', True), ('off', False)]:
                assert json.loads(subprocess.check_output([exe, 'confirmations', operation], env=env)) == enabled
                settings = json.loads(gui.read_bytes())
                assert ('auto_convert_before_send' in settings['questions_to_auto_skip']) == enabled
                assert (
                    'question:auto_convert_before_send' in settings['disabled_confirmation_descriptions']
                ) == enabled
                assert settings['disabled_confirmation_descriptions']['question:another_question'] == {'title': 'Other'}
                assert 'another_question' in settings['questions_to_auto_skip']
            # An existing stock preference is immediately recognized.
            gui.write_text(json.dumps({'questions_to_auto_skip': ['auto_convert_before_send']}))
            assert json.loads(subprocess.check_output([exe, 'confirmations', 'show'], env=env))
    for name, accepted, formats, consent, prev, status, offer in CASES:
        results = []
        for ref in (True, False):
            if not ref and exe == '--record':
                break
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / 'Reader').mkdir()
                prefs['input_format_order'] = prefs.defaults['input_format_order']
                db, i = fixtures(root, formats, prev)
                try:
                    if ref:
                        result = stock(root, db, i, accepted, consent)
                    else:
                        raw = subprocess.check_output(
                            [exe, root / 'Library', root / 'Reader', accepted, 'accept' if consent else 'decline']
                        )
                        result = json.loads(raw)
                    assert result['status'] == status, (name, result)
                    if result.get('offer') is not None:
                        assert tuple(result['offer']) == offer, (name, result, offer)
                    elif offer and not (ref and not consent):
                        raise AssertionError((name, result))
                    # Reopen the reference DB so its cached formats include the Rust process's commit.
                    db.close()
                    from calibre.db.legacy import LibraryDatabase

                    db = LibraryDatabase(str(root / 'Library'))
                    assert set(db.new_api.formats(i)) == {f.upper() for f in formats} | (
                        {offer[1].upper()} if consent and offer else set()
                    )
                    results.append(inspect(root, db.new_api, i, result, formats))
                finally:
                    db.close()
        assert len(set((str(r) for r in results))) == 1, (name, results)
        if results[0] and offer:
            assert results[0][1] == ['MARKER' + offer[0].upper()], (name, results)
        print('MATCH', name, status, results[0], flush=True)


def wireless_peer(port, destination):
    from wireless import Reader
    from time import monotonic, sleep

    reader = Reader()
    reader.connect(('127.0.0.1', int(port)), 'conversion-test')
    stop = monotonic() + 25
    while monotonic() < stop and not reader.store:
        if reader.failure:
            raise reader.failure
        sleep(0.04)
    assert len(reader.store) == 1, (reader.failure, reader.opcodes)
    [(path, (_, content))] = reader.store.items()
    assert path.lower().endswith('.epub')
    destination.write_bytes(content)
    with ZipFile(io.BytesIO(content)) as epub:
        assert any(b'MARKERWIRELESS' in epub.read(n) for n in epub.namelist() if n.endswith(('.html', '.xhtml')))
    reader.join()


if __name__ == '__main__':
    if sys.argv[1] == '--wireless-peer':
        wireless_peer(sys.argv[2], Path(sys.argv[3]))
    elif sys.argv[1] == '--inside':
        compare(sys.argv[2])
    else:
        with tempfile.TemporaryDirectory() as tmp:
            env = dict(
                os.environ,
                CALIBRE_CONFIG_DIRECTORY=tmp + '/config',
                CALIBRE_CACHE_DIRECTORY=tmp + '/cache',
                QT_QPA_PLATFORM='offscreen',
            )
            env.pop('CALIBRE_DEVELOP_FROM', None)
            cmd = 'import sys;p=sys.argv.pop(1);sys.argv[0]=p;exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            subprocess.run(
                [
                    Path(env['CALIBRE_BIN_DIR']) / 'calibre-debug',
                    '-c',
                    cmd,
                    '--',
                    str(Path(__file__).resolve()),
                    '--inside',
                    sys.argv[1],
                ],
                env=env,
                check=True,
            )
