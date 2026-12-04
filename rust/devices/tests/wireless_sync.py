"""Compare reader-supplied sync fields and format decisions using a real stock database.

The native example accepts the same library and wire metadata as the stock driver.
Each case is a separate process with a private database and configuration.
"""

import io
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

NOW = '2023-05-03T12:30:00+00:00'
OLD = '2023-05-01T10:00:00+00:00'
RECENT = '2023-05-02T10:00:00+00:00'
LATER = '2023-05-04T10:00:00+00:00'
DEFAULT_DEVICE = {
    'isReadSyncCol': '#read',
    'isReadDateSyncCol': '#lastread',
    'willAskForUpdateBooks': False,
}
CASES = {
    'absent-device-fields': {},
    'standard-false-to-true': {
        'book': {'_is_read_': True},
        'was_read': False,
        'library_read': False,
    },
    'standard-false-is-a-value': {
        'book': {'_is_read_': False},
        'was_read': True,
        'library_read': True,
    },
    'standard-unchanged-reader-keeps-new-library-value': {
        'book': {'_is_read_': True},
        'was_read': True,
        'library_read': False,
    },
    'standard-clear-date': {
        'book': {'_last_read_date_': None},
        'was_date': OLD,
        'library_date': RECENT,
    },
    'standard-date-offset-equivalent': {
        'book': {'_last_read_date_': '2023-05-01T12:00:00+02:00'},
        'was_date': OLD,
        'library_date': RECENT,
    },
    'standard-both-values-changed': {
        'book': {'_is_read_': True, '_last_read_date_': RECENT},
        'was_read': False,
        'was_date': OLD,
    },
    'initial-non-null-reader-wins': {
        'book': {'_sync_type_': 2, '_is_read_': False, '_last_read_date_': OLD},
        'library_read': True,
        'library_date': RECENT,
    },
    'initial-null-reader-keeps-library': {
        'book': {'_sync_type_': 2, '_is_read_': None, '_last_read_date_': None},
        'library_read': True,
        'library_date': OLD,
    },
    'initial-missing-device-values': {
        'book': {'_sync_type_': 2},
        'library_read': True,
        'library_date': OLD,
    },
    'device-generated-metadata': {
        'book': {'_sync_type_': 3, '_is_read_': True, '_last_read_date_': RECENT},
        'library_read': False,
    },
    'column-absent': {
        'device': {'isReadSyncCol': '#absent'},
        'book': {'_is_read_': True, '_last_read_date_': OLD},
    },
    'invalid-bool-column': {
        'device': {'isReadSyncCol': '#lastread'},
        'book': {'_is_read_': True, '_last_read_date_': OLD},
    },
    'invalid-date-column': {
        'device': {'isReadDateSyncCol': '#read'},
        'book': {'_is_read_': True, '_last_read_date_': OLD},
    },
    'no-sync-columns': {
        'device': {'isReadSyncCol': None, 'isReadDateSyncCol': None},
        'book': {'_sync_type_': 2, '_is_read_': True},
    },
    'format-opt-out': {'book': {'_format_mtime_': OLD}},
    'format-reader-older': {'update': True, 'book': {'_format_mtime_': OLD}},
    'format-same-time': {'update': True, 'book': {'_format_mtime_': RECENT}},
    'format-null-time': {'update': True, 'book': {'_format_mtime_': None}},
    'format-reader-newer': {'update': True, 'book': {'_format_mtime_': NOW}},
    'format-absent-on-device': {'update': True},
    'format-absent-in-library': {
        'update': True,
        'book': {'lpath': 'Books/Title.epub', '_format_mtime_': OLD},
    },
    'format-in-future': {'update': True, 'format_time': LATER, 'book': {'_format_mtime_': OLD}},
    'format-independent-of-invalid-column': {
        'update': True,
        'device': {'isReadSyncCol': '#absent'},
        'book': {'_format_mtime_': OLD},
    },
}


def exercise(mode, name, native=None):
    from contextlib import redirect_stdout
    from datetime import datetime, timezone
    from unittest.mock import patch
    from calibre.db.legacy import LibraryDatabase
    from calibre.devices.smart_device_app.driver import SMART_DEVICE_APP
    from calibre.ebooks.metadata.book.base import Metadata

    if not __debug__:
        raise RuntimeError("Stock comparison requires active assertions")
    scenario = CASES[name]
    device = dict(DEFAULT_DEVICE, **scenario.get('device', {}))
    if scenario.get('update'):
        device['willAskForUpdateBooks'] = True
    date = lambda s: datetime.fromisoformat(s) if s else None
    with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
        temp = Path(tmp)
        root = temp / 'Library'
        root.mkdir()
        library = LibraryDatabase(str(root))
        library.new_api.create_custom_column('read', 'Read', 'bool', False)
        library.new_api.create_custom_column('lastread', 'Last read', 'datetime', False)
        library.close()
        library = LibraryDatabase(str(root))
        api = library.new_api
        book_id = api.create_book_entry(Metadata('Sync fixture', ['Test Author']))
        raw = b'Content must survive metadata and sync decisions.'
        api.add_format(book_id, 'TXT', io.BytesIO(raw), run_hooks=False)
        path = Path(api.format_abspath(book_id, 'TXT'))
        ts = date(scenario.get('format_time', RECENT)).timestamp()
        os.utime(path, (ts, ts))
        for k, val in (
            ('#read', scenario.get('library_read')),
            ('#lastread', date(scenario.get('library_date'))),
        ):
            if val is not None:
                api.set_field(k, {book_id: val})
        mi = api.get_metadata(book_id)
        mi.set('#read', scenario.get('was_read'))
        mi.set('#lastread', date(scenario.get('was_date')))
        fields = {'lpath': 'Books/Sync fixture - Author.txt', **scenario.get('book', {})}
        for k, v in fields.items():
            mi.set(k, v)
        data = dict(fields, uuid=mi.uuid, title=mi.title, authors=mi.authors)
        data['user_metadata'] = {
            k: dict(mi.get_user_metadata(k, True)) for k in ('#read', '#lastread')
        }

        def serial(value):
            if isinstance(value, datetime):
                return value.astimezone(timezone.utc).isoformat()
            if isinstance(value, (set, frozenset)):
                return sorted(value)
            raise TypeError(type(value))

        case = {'id': book_id, 'now': NOW, 'device': device, 'book': data}
        library.close()
        if mode == 'original':
            library = LibraryDatabase(str(root))
            driver = SMART_DEVICE_APP(None)
            driver.have_checked_sync_columns = False
            driver.have_bad_sync_columns = False
            driver.is_read_sync_col = device['isReadSyncCol']
            driver.is_read_date_sync_col = device['isReadDateSyncCol']
            driver.will_ask_for_update_books = device['willAskForUpdateBooks']
            driver.set_temp_mark_when_syncing_read = False
            driver._show_message = lambda _message: None
            with patch('calibre.utils.date.now', return_value=date(NOW)):
                _, (fmt, future) = driver.synchronize_with_db(library, book_id, mi, True)
            outcome = {
                'force': bool(mi.get('_force_send_metadata_')),
                'format': fmt,
                'future': future,
            }
            library.close()
        elif mode == 'native':
            case_file = temp / 'input.json'
            case_file.write_text(json.dumps(case, default=serial))
            result = subprocess.run(
                [native, root, case_file], capture_output=True, text=True, timeout=30
            )
            if result.returncode:
                raise RuntimeError(result.stderr)
            outcome = json.loads(result.stdout)
        else:
            return json.loads(json.dumps(case, default=serial))
        assert path.read_bytes() == raw
        assert path.stat().st_mtime == ts
        library = LibraryDatabase(str(root))
        try:
            outcome['read'] = library.new_api.field_for('#read', book_id)
            outcome['lastread'] = (
                serial(d) if (d := library.new_api.field_for('#lastread', book_id)) else None
            )
        finally:
            library.close()
        return outcome


def invoke(mode, name):
    with tempfile.TemporaryDirectory() as profile:
        env = dict(
            os.environ,
            CALIBRE_CONFIG_DIRECTORY=profile,
            CALIBRE_CACHE_DIRECTORY=profile,
            CALIBRE_IGNORE_CUSTOM_PLUGINS='1',
            CALIBRE_NO_LIVE_MODULES='1',
            TZ='UTC',
        )
        for option in ('CALIBRE_DEVELOP_FROM', 'CALIBRE_OVERRIDE_DATABASE_PATH'):
            env.pop(option, None)
        stock = Path(env['CALIBRE_BIN_DIR']) / (
            'calibre-debug.exe' if os.name == 'nt' else 'calibre-debug'
        )
        r = subprocess.run(
            [
                stock,
                '-c',
                "import sys; p=sys.argv.pop(1); sys.argv[0]=p; exec(compile(open(p,'rb').read(),p,'exec',optimize=0),dict(__name__='__main__',__file__=p))",
                Path(__file__).resolve(),
                'execute',
                mode,
                name,
            ],
            env=env,
            text=True,
            capture_output=True,
            timeout=50,
        )
        if r.returncode or not r.stdout.strip():
            raise RuntimeError(r.stderr + r.stdout)
        print(json.dumps(json.loads(r.stdout), sort_keys=True))


def replay():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        inputs = root / 'inputs.jsonl'
        inputs.write_text(
            ''.join(json.dumps({'name': name, 'args': [name]}) + '\n' for name in CASES)
        )
        tool = os.environ.get('RUST_ANYTHING', 'rust-anything')
        prefix = [sys.executable, str(Path(__file__).resolve()), 'invoke']
        subprocess.run(
            [
                tool,
                'app',
                'record',
                root,
                '--name',
                'wireless-sync',
                '--inputs',
                inputs,
                '--no-traps',
                '--',
                *prefix,
                'original',
            ],
            check=True,
        )
        subprocess.run(
            [tool, 'app', 'replay', root, '--build', shlex.join([*prefix, 'native'])], check=True
        )


if __name__ == '__main__':
    if sys.argv[1:2] == ['execute']:
        print(
            json.dumps(
                exercise(sys.argv[2], sys.argv[3], os.environ.get('WIRELESS_SYNC_FIXTURE')),
                sort_keys=True,
            )
        )
    elif sys.argv[1:2] == ['invoke']:
        invoke(sys.argv[2], sys.argv[3])
    else:
        replay()
