"""Compare automatic format refresh failures and retry on the same paired socket."""

import io
import json
import os
import socket
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch
from wireless import Reader, accept

VISIBLE = 'Shelf/Visible.txt'
OTHER = 'Shelf/Other.txt'
CONTENT = b'Fresh library version.\n' * 47
OLD = b'Reader previously had these bytes.'
BUDGET = 2 * 1024 * 1024


def setup(library):
    from calibre.db.legacy import LibraryDatabase
    from calibre.ebooks.metadata.book.base import Metadata

    db = LibraryDatabase(str(library))
    items = {}
    for n, path in enumerate([VISIBLE, OTHER]):
        api = db.new_api
        i = api.create_book_entry(Metadata('Book ' + str(n), ['Test']))
        api.add_format(i, 'TXT', io.BytesIO(CONTENT), run_hooks=False)
        book = api.get_metadata(i)
        items[path] = [
            dict(
                lpath=path,
                uuid=book.uuid,
                title=book.title,
                authors=book.authors,
                last_modified=book.last_modified.isoformat(),
                _format_mtime_='2001-01-01T00:00:00+00:00',
            ),
            OLD,
        ]
    db.close()
    return items


def client(items):
    r = Reader()
    r.use_cache = True
    r.capabilities = {'willAskForUpdateBooks': True}
    r.available = BUDGET - 1
    r.store = {p: [dict(v), bytes(data)] for p, (v, data) in items.items()}
    return r


def stock(root):
    from calibre.customize.ui import device_plugins
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.errors import FreeSpaceError, UserFeedback
    from calibre.devices.smart_device_app import driver as smart
    from calibre.utils import mdns
    from zeroconf import IPVersion, Zeroconf
    from calibre.constants import numeric_version

    if not __debug__ or numeric_version != (9, 20, 0):
        raise AssertionError('Requires calibre 9.20 with active assertions')
    items = setup(root / 'Library')
    (root / 'ids.json').write_text(json.dumps({p: m for p, (m, _) in items.items()}))
    db = LibraryDatabase(str(root / 'Library'))
    d = next(d for d in device_plugins() if type(d) is smart.SMART_DEVICE_APP)
    d.startup()
    d.settings()
    d.set_option('force_ip_address', '127.0.0.1')
    d.set_option('password', '')
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    d.set_option('use_fixed_port', True)
    d.set_option('port_number', str(port))
    r = client(items)
    with (
        Zeroconf(interfaces=['127.0.0.1'], ip_version=IPVersion.V4Only) as z,
        patch.object(socket, 'gethostname', return_value='transfer-test'),
        patch.object(mdns, '_server', z),
        patch.object(mdns, 'get_external_ip', return_value='127.0.0.1'),
        patch.object(smart, 'get_all_ips', return_value={'lo': [{'addr': '127.0.0.1'}]}),
    ):
        try:
            msg = d.start_plugin()
            assert not msg, msg
            r.connect(('127.0.0.1', port), '')
            d.open(accept(d), db.new_api.library_id)
            d.set_progress_reporter(None)
            d.get_device_information()
            d.set_library_info('Fixture library', db.new_api.library_id, db.new_api.field_metadata)

            def refresh():
                inventory = d.books()
                files = []
                names = []
                entries = []
                for n, book in enumerate(inventory):
                    i = db.new_api.lookup_by_uuid(book.uuid)
                    _, (name, future) = d.synchronize_with_db(db, i, book, n == 0)
                    assert not future and name
                    files.append(db.new_api.format_abspath(i, 'TXT'))
                    names.append(name)
                    entries.append(db.new_api.get_metadata(i))
                assert len(files) == 2
                return d.upload_books(files, names, metadata=entries)

            for available in [BUDGET - 1, BUDGET + len(CONTENT)]:
                r.available = available
                try:
                    refresh()
                except FreeSpaceError:
                    pass
                else:
                    raise AssertionError('stock ignored total space required for both books')
                assert d.is_connected and r.opcodes.count(8) == 0
                assert len(d.books()) == 2 and all(data == OLD for _, data in r.store.values())
            r.available = BUDGET + 2 * len(CONTENT)
            r.reject = True
            try:
                refresh()
            except UserFeedback:
                pass
            else:
                raise AssertionError('Stock did not report the reader refusal')
            assert d.is_connected and len(d.books()) == 2 and all(data == OLD for _, data in r.store.values())
            r.reject = False
            assert len(refresh()) == 2
            assert d.is_connected and r.opcodes.count(8) == 3
            assert len(d.books()) == 2 and all(data == CONTENT for _, data in r.store.values())
            d.eject()
            r.join()
        finally:
            d.stop_plugin()
            db.close()


def native(root, exe, env):
    items = json.loads((root / 'ids.json').read_text())
    r = client({p: [m, OLD] for p, m in items.items()})
    with subprocess.Popen([exe, root, '', root / 'Library'], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as server:
        try:

            def request(op):
                server.stdin.write(json.dumps({'op': op}) + '\n')
                server.stdin.flush()
                ans = json.loads(server.stdout.readline())
                assert not isinstance(ans, dict) or 'error' not in ans, ans
                return ans

            port = json.loads(server.stdout.readline())['port']
            r.connect(('127.0.0.1', port), '')
            connected = request('event')
            assert 'connected' in connected and len(connected['books']) == 2, connected
            notice = request('event')
            assert 'space' in notice['transfer_error'].lower() and r.opcodes.count(8) == 0
            assert all(data == OLD for _, data in r.store.values())
            r.available = BUDGET + len(CONTENT)
            assert request('refresh') and len(request('event')['books']) == 2
            assert 'space' in request('event')['transfer_error'].lower() and r.opcodes.count(8) == 0
            assert all(data == OLD for _, data in r.store.values())
            r.available = BUDGET + 2 * len(CONTENT)
            r.reject = True
            assert request('refresh') and len(request('event')['books']) == 2
            assert 'refused' in request('event')['transfer_error'].lower()
            assert all(data == OLD for _, data in r.store.values())
            r.reject = False
            assert request('refresh') and len(request('event')['books']) == 2
            assert r.opcodes.count(8) == 3 and all(data == CONTENT for _, data in r.store.values())
            assert 'transfer_error' not in request('event')
            assert request('eject') and 'disconnected' in request('event')
            r.join()
        finally:
            server.stdin.close()


if __name__ == '__main__':
    if sys.argv[1] == '--stock':
        stock(Path(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = dict(os.environ, CALIBRE_CONFIG_DIRECTORY=tmp + '/config', CALIBRE_CACHE_DIRECTORY=tmp + '/cache')
            env.pop('CALIBRE_DEVELOP_FROM', None)
            command = 'import os,sys;p=sys.argv.pop(1);sys.argv[0]=p;sys.path.insert(0,os.path.dirname(p));exec(compile(open(p,"rb").read(),p,"exec",optimize=0),dict(__name__="__main__",__file__=p))'
            subprocess.run(
                [Path(env['CALIBRE_BIN_DIR']) / 'calibre-debug', '-c', command, '--', str(Path(__file__).resolve()), '--stock', root], env=env, check=True
            )
            if sys.argv[1] != '--record':
                native(root, Path(sys.argv[1]), env)
            print('Both books stayed intact while the batch exceeded available space. Pairing survived and refreshing sent both books on the same socket.')
