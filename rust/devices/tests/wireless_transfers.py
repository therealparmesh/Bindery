"""Compare stock SmartDevice transfer constraints with a native socket session."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from koreader import host, reader as released
from wireless import Reader

DATA = b'wireless transfer bytes\n'
RESERVE = 2 * 1024 * 1024
DEFAULT = '{author_sort}/{title} - {authors}'
SHORT = 'Plain book'
LONG = ('The opening ABCDEFGHIJKLMNOPQRSTUVWXYZ ' * 8) + ' final words'
AUTHOR = 'Reader, June'


def cases():
    items = [
        ('short', SHORT, AUTHOR, 40, True, []),
        ('ko-long', LONG, AUTHOR, 37, True, []),
        ('long-folder', LONG, ('Directory ' * 23) + 'end', 37, True, []),
        ('small-budget', LONG, AUTHOR, 103, True, []),
        ('large-budget', LONG, AUTHOR, 0, True, []),
        ('flat', LONG, AUTHOR, 37, False, []),
        ('tag-folders', LONG, AUTHOR, 37, True, ['/My shelves/Classics']),
        ('punctuation', '_A+B: summer? Finale', AUTHOR, 37, True, []),
        ('diacritics', 'Über naïve – été', AUTHOR, 37, True, []),
    ]
    for i, (key, title, sort, used, subdirs, tags) in enumerate(items):
        yield (
            key,
            dict(
                title=title,
                authors=['June Reader'],
                author_sort=sort,
                application_id=i + 11,
                tags=tags,
                uuid=f'68384fc4-957f-4ee4-b88d-{i + 1:012d}',
                last_modified='2026-12-01T00:00:00+00:00',
            ),
            used,
            subdirs,
        )


def stock(root):
    from calibre.devices.errors import FreeSpaceError
    from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
    from calibre.ebooks.metadata.book.base import Metadata
    from types import SimpleNamespace
    from calibre.constants import numeric_version

    if not __debug__ or numeric_version != (9, 20, 0):
        raise ValueError('Requires stock calibre 9.20 with assertions enabled')
    source = root / 'stock.txt'
    source.write_bytes(DATA)
    driver = SMART_DEVICE_APP(None)
    driver.save_template = lambda: DEFAULT
    driver.known_metadata = {}
    driver.report_progress = lambda *args: None
    driver.client_wants_uuid_file_names = False
    queries = []
    sent = []

    def free():
        queries.append(available)
        return available, 0, 0

    driver.free_space = free

    def put(infile, path, *args):
        sent.append(path)
        return len(DATA), path

    driver._put_file = put
    conf = SimpleNamespace(extra_customization=SMART_DEVICE_APP.EXTRA_CUSTOMIZATION_DEFAULT[:], use_subdirs=True)
    driver.settings = lambda: conf
    result = {}
    for label, fields, used, subdirs in cases():
        meta = Metadata(fields['title'], fields['authors'])
        for k, v in fields.items():
            if k != 'last_modified':
                setattr(meta, k, v)
        driver.exts_path_lengths = {'txt': used}
        conf.use_subdirs = subdirs
        conf.extra_customization[12] = False
        available = RESERVE + len(DATA)
        before = len(queries)
        [(path, _)] = driver.upload_books([str(source)], ['book.txt'], metadata=[meta])
        assert len(queries) == before + 1 and path == sent[-1]
        result[label] = path
        available -= 1
        count = len(sent)
        try:
            driver.upload_books([str(source)], ['book.txt'], metadata=[meta])
        except FreeSpaceError:
            pass
        else:
            raise AssertionError('Stock sent a file below the reserve')
        assert len(sent) == count
        conf.extra_customization[17] = True
        before = len(queries)
        driver.upload_books([str(source)], ['book.txt'], metadata=[meta])
        assert len(queries) == before
        conf.extra_customization[17] = False
    (root / 'oracle.json').write_text(json.dumps(result))


def run(exe, stockbins, root, client=None):
    env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=str(root / 'conf'), CALIBRE_CACHE_DIRECTORY=str(root / 'cache'))
    env.pop('CALIBRE_DEVELOP_FROM', None)
    (root / 'conf').mkdir()
    cmd = 'import sys; p=sys.argv.pop(1); sys.argv[0]=p; sys.path.insert(0, __import__("os").path.dirname(p)); exec(compile(open(p,"rb").read(),p,"exec",optimize=0), dict(__name__="__main__",__file__=p))'
    subprocess.run(
        [stockbins / 'calibre-debug', '-c', cmd, '--', str(Path(__file__).resolve()), '--stock', root], check=True, env=env, stdout=subprocess.DEVNULL
    )
    expected = json.loads((root / 'oracle.json').read_text())
    if exe is None:
        for label, path in expected.items():
            print('MATCH', label, path)
        return
    (root / 'original.txt').write_bytes(DATA)
    config = root / 'conf/device_drivers_SMART_DEVICE_APP.py.json'

    def settings(subdirs, ignore):
        extra = [None] * 18
        extra[12] = False
        extra[17] = ignore
        config.write_text(json.dumps(dict(save_template=DEFAULT, use_subdirs=subdirs, extra_customization=extra)))

    for label, fields, reserved, subdirs in cases():
        settings(subdirs, False)
        with host(exe, root, env) as (port, command):
            reader = Reader()
            reader.capabilities = {'extensionPathLengths': {'txt': reserved}}
            reader.connect(('127.0.0.1', port), 'wire-test')
            assert 'connected' in command('event')
            reader.available = len(DATA) + RESERVE - 1
            try:
                command('send', metadata=fields)
            except RuntimeError as e:
                assert 'insufficient free space' in str(e)
            else:
                raise AssertionError('Rust sent a file below the reserve')
            assert reader.opcodes.count(8) == 0 and reader.opcodes.count(5) == 1
            reader.available += 1
            reader.reject = True
            try:
                command('send', metadata=fields)
            except RuntimeError as e:
                assert 'Reader refused' in str(e)
            else:
                raise AssertionError('Lost reader refusal')
            reader.reject = False
            assert command('send', metadata=fields)
            [sent] = command('event')['books']
            assert sent['path'] == expected[label], (label, expected[label], sent['path'])
            assert reader.store[expected[label]][1] == DATA
            count = reader.opcodes.count(5)
            settings(subdirs, True)
            reader.available = 0
            assert command('send', metadata=fields)
            assert reader.opcodes.count(5) == count
            assert command('event')['books'] and command('eject')
            reader.join()
        print('MATCH', label, expected[label])
    if client:
        (root / 'inbox').mkdir()
        settings(True, False)
        _, fields, _, _ = next(x for x in cases() if x[0] == 'ko-long')
        with host(exe, root, env) as (port, command), released(client, root, port, command):
            assert command('send', metadata=fields) and command('event')['books']
            assert (root / 'inbox' / expected['ko-long']).read_bytes() == DATA
            assert command('eject')
        print('Released KOReader received the long title at the stock negotiated path.')


if __name__ == '__main__':
    if len(sys.argv) > 1 and sys.argv[1] == '--stock':
        stock(Path(sys.argv[2]))
    else:
        with TemporaryDirectory() as temp:
            run(
                None if sys.argv[1] == '--record' else Path(sys.argv[1]).resolve(),
                Path(os.environ['CALIBRE_BIN_DIR']),
                Path(temp),
                sys.argv[2] if len(sys.argv) > 2 else None,
            )
