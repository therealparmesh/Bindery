"""Exercise a real synchronized native listener, with independent reader and database inspection."""

import json
import os
import sqlite3
import subprocess
import tempfile
import time
from pathlib import Path
from wireless import Reader

RUST = Path(__file__).resolve().parents[2]
OLD = '2018-01-01T00:00:00+00:00'
PATH = 'Shelf/Reader-specific original name.txt'


def binary(crate, name, example=False):
    manifest = RUST / crate / 'Cargo.toml'
    subprocess.run(
        [
            'cargo',
            'build',
            '--quiet',
            '--locked',
            '--manifest-path',
            manifest,
            *(('--example', name) if example else ('--bin', name)),
        ],
        check=True,
    )
    info = subprocess.check_output([
        'cargo',
        'metadata',
        '--format-version',
        '1',
        '--no-deps',
        '--manifest-path',
        manifest,
    ])
    return (
        Path(json.loads(info)['target_directory'])
        / 'debug'
        / ('examples' if example else '')
        / (name + ('.exe' if os.name == 'nt' else ''))
    )


def session(exe, cli, root, password):
    lib = root / 'Library'
    env = dict(
        os.environ,
        CALIBRE_CONFIG_DIRECTORY=str(root / 'config'),
        CALIBRE_CACHE_DIRECTORY=str(root / 'cache'),
    )

    def db(*args):
        subprocess.run(
            [cli, 'calibredb', *args, '--with-library', lib],
            env=env,
            check=True,
            capture_output=True,
        )

    db('create')
    source = root / 'Purchased.txt'
    source.write_bytes(b'The library version of this book.\n')
    db('add', source)
    db('add_custom_column', 'read', 'Read', 'bool')
    db('add_custom_column', 'lastread', 'Last read', 'datetime')

    def query(sql):
        with sqlite3.connect(lib / 'metadata.db') as c:
            return c.execute(sql).fetchone()

    uuid, modified = query('SELECT uuid,last_modified FROM books WHERE id=1')
    # Calibre's format lookup tolerates a synced library folder with a different file basename.
    if not password:
        registered = next(lib.rglob('*.txt'))
        registered.rename(registered.with_name('Renamed on another computer.txt'))
    reader = Reader()
    reader.use_cache = True
    reader.capabilities = dict(
        willAskForUpdateBooks=True,
        isReadSyncCol='#read',
        isReadDateSyncCol='#lastread',
        setTempMarkWhenReadInfoSynced=True,
    )
    reader.store[PATH] = [
        dict(
            lpath=PATH,
            uuid=uuid,
            title='On reader',
            authors=['Reader'],
            last_modified=modified.replace(' ', 'T'),
            _is_read_=True,
            _format_mtime_=OLD,
            user_metadata={'#read': {'#value#': False}},
        ),
        b'Old reader bytes',
    ]
    unknown = 'Shelf/Unknown.txt'
    reader.store[unknown] = [
        dict(
            reader.store[PATH][0],
            uuid='unknown-book',
            application_id=1,
            lpath=unknown,
            _is_read_=False,
        ),
        b'Unrelated',
    ]
    with subprocess.Popen(
        [exe, root, password, lib],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as host:
        endpoint = ('127.0.0.1', json.loads(host.stdout.readline())['port'])

        def request(op):
            host.stdin.write(json.dumps({'op': op}) + '\n')
            host.stdin.flush()
            return json.loads(host.stdout.readline())

        if password:
            reader.connect(endpoint, 'incorrect')
            assert 'password' in request('event')['disconnected'].lower()
            reader.join()
            assert (
                query('SELECT value FROM custom_column_1 WHERE book=1') is None
                and 8 not in reader.opcodes
            )
        reader.connect(endpoint, password)
        paired = request('event')
        assert 'connected' in paired, paired
        assert request('event') == {'changed': True, 'future': [], 'marks': [1]}
        assert (
            reader.inventory_requests[-1]['supportsSync']
            and reader.inventory_requests[-1]['canSupportBookFormatSync']
        )
        assert query('SELECT value FROM custom_column_1 WHERE book=1') == (1,)
        assert reader.store[PATH][1] == source.read_bytes() and reader.opcodes.count(8) == 1
        assert reader.store[unknown][1] == b'Unrelated'
        assert reader.store[PATH][0]['user_metadata']['#read']['#value#'] is True
        assert reader.store[PATH][0]['_is_read_'] is True
        assert request('eject') is True and 'disconnected' in request('event')
        reader.join()
        reader.connect(endpoint, password)
        assert 'connected' in request('event')
        assert request('event') == {'changed': False, 'future': [], 'marks': []}
        assert reader.cache_requests[-1] == 0 and reader.opcodes.count(8) == 1
        # A changed flag comes from the cache index, even though last_modified still matches.
        reader.store[PATH][0]['_is_read_'] = False
        assert request('refresh') is True and 'books' in request('event')
        assert request('event')['changed'] and reader.cache_requests[-1] == 0
        assert query('SELECT value FROM custom_column_1 WHERE book=1') == (0,)
        assert reader.opcodes.count(8) == 1
        # Future files generate a toast and desktop notice and never replace reader bytes.
        actual = next(lib.rglob('*.txt'))
        future = time.time() + 7200
        os.utime(actual, (future, future))
        assert request('refresh') is True and 'books' in request('event')
        assert request('event')['future'] and reader.messages and reader.opcodes.count(8) == 1
        assert request('eject') is True and 'disconnected' in request('event')
        reader.join()
        host.stdin.close()


if __name__ == '__main__':
    exe = binary('devices', 'wireless_fixture', True)
    cli = binary('app', 'calibre-cli')
    for password in ('sync-password', ''):
        with tempfile.TemporaryDirectory() as tmp:
            session(exe, cli, Path(tmp), password)
    print(
        'Verified wire handshake and opt-in, custom fields, cache-only reader edits, matched format replacement, marks, rejected password, passwordless access, disconnected retry and future timestamps.'
    )
